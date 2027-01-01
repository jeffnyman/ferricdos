//! The mouse driver: interrupt 33h.
//!
//! On a PC the mouse is two things. One is hardware, a box on the end
//! of a serial cable or a card in a slot. The other is a program,
//! `MOUSE.COM`, that talks to the hardware and answers interrupt 33h,
//! and that is the only part other programs ever deal with. So this
//! is the driver and there is no hardware behind it: the frontend
//! says how far the mouse moved and which buttons changed, and the
//! driver keeps track, as the BIOS and DOS here are Rust behind an
//! entry point in the ROM.
//!
//! The functions follow the Microsoft mouse driver's interface as
//! Ralf Brown's Interrupt List documents it, function by function.
//!
//! **Where the mouse is.** The driver keeps a position in dots of a
//! screen that is 640 across in every mode the BIOS has up to 13h,
//! and as many down as the mode has lines. In a mode with fewer dots
//! or with characters, the position a program is told is the corner
//! of the dot or character the mouse is in: a multiple of 8 each way
//! in 80 columns of text, of 16 across in 40 columns, of 2 across in
//! the 320-dot graphics modes.
//!
//! **Mickeys.** The mouse reports movement in its own unit, the
//! mickey, about a two-hundredth of an inch. The driver turns mickeys
//! into dots at a ratio a program can set: 8 mickeys to 8 dots
//! across and 16 to 8 down, unless it says otherwise.
//!
//! **A program's own routine.** A program can hand the driver a
//! routine to call when the mouse moves or a button changes (function
//! 0Ch), and say which of those it cares about. A real mouse
//! interrupts the processor when it has something to say, and the
//! driver's routine for that interrupt is what calls the program's.
//! It is the same here. When something the program asked about
//! happens, the driver raises interrupt request line 4, the one a
//! serial mouse on the first serial port uses. That leads to a
//! routine in the ROM, [`INTERRUPT`], which saves the registers,
//! calls the program's routine with the news in them, tells the
//! interrupt controller it is done and puts the registers back. It is
//! real instructions but for one entry point in the middle, where
//! [`Mouse::interrupt`] fills in the registers and sends the
//! processor to the program's routine.
//!
//! **The cursor.** The adapter knows nothing of a mouse. The driver
//! draws the cursor itself, into video memory, and puts back what was
//! under it before drawing it somewhere else. A program that draws
//! while the cursor is showing is expected to hide it first and show
//! it again after (functions 02h and 01h), and hiding is counted, so
//! that two hides take two shows to undo.
//!
//! In a text mode the cursor is one character. The character and its
//! colors are a word of video memory, and the driver ANDs that word
//! with one mask and exclusive-ORs it with another. The masks a reset
//! chooses leave the character alone and flip its colors. In a
//! graphics mode the cursor is a shape sixteen dots square, again a
//! mask to AND with and a mask to exclusive-OR with, a bit to a dot.
//! One dot of the shape is the hot spot, the one that sits where the
//! mouse is.
//!
//! The cursor is brought up to date by [`Mouse::draw_cursor`], which
//! the emulator calls after the mouse moves and after every call to
//! the driver.
//!
//! **What this does not do.** A text cursor that is the adapter's own
//! blinking one (function 0Ah with `BX` = 1) is kept and not shown.
//! And these functions are not here at all: 10h, 13h, 15h to 17h, 18h
//! and up except 21h and 24h.
//!
//! Some things are my own reading where the list is silent.
//!
//! - A real driver watches for the video mode changing and starts
//!   over with the new screen's size. This notices a change the next
//!   time the mouse moves or a program calls, and then does what a
//!   reset does to the position, the limits and the cursor, leaving
//!   the rest alone.
//! - The list does not say what cursor a reset chooses for graphics
//!   modes. Mine is an arrow of my own drawing, white with a black
//!   edge, with its tip as the hot spot.
//! - The list says only that the masks are a bit to a dot, sixteen
//!   dots a row. So the shape is sixteen dots wide in every graphics
//!   mode, the 320-dot ones included, and a bit stands for a whole
//!   dot: all of it kept or none, and flipped to white or not. White
//!   is the mode's last color, and color 15 in mode 13h.
//! - When the driver takes the cursor away, a dot or character that
//!   no longer holds what the driver drew is left as it is. Something
//!   else has been drawn there since, and the old contents would be
//!   wrong.
//! - The program's routine is told only about the kinds of thing it
//!   asked for. If several happen before the routine can be called,
//!   it is called once and told all of them, with the position and
//!   buttons as they are by then.
//! - The interrupt controller is told the interrupt is over after
//!   the program's routine returns, not before, so the routine is
//!   never called again while it is still running.

use crate::bios::dots::{self, Picture};
use crate::cpu::{Cpu, Reg16, SegReg};
use crate::io::IoBus;
use crate::memory::{Memory, physical_address};

/// Where the driver's entry point is in the ROM's segment: a
/// do-nothing instruction, where the emulator runs [`Mouse::call`],
/// and then a return from the interrupt. It follows DOS's own, and
/// DOS points interrupt 33h at it when the machine has a mouse.
pub(crate) const ENTRY: u16 = 0xD070;

/// The driver's routine for the mouse's interrupt. It saves nine
/// registers, comes to an entry point where the emulator runs
/// [`Mouse::interrupt`], and then ends the interrupt and puts the
/// registers back.
pub(crate) const INTERRUPT: u16 = 0xD080;

/// The entry point inside that routine.
pub(crate) const INTERRUPT_ENTRY: u16 = INTERRUPT + 9;

/// The interrupt request line the mouse uses, and the interrupt that
/// line leads to.
pub(crate) const REQUEST_LINE: u8 = 4;
const REQUEST_INTERRUPT: u8 = 0x08 + REQUEST_LINE;

/// The interrupt controller's ports: commands, and the mask.
const CONTROLLER_COMMAND: u8 = 0x20;
const CONTROLLER_MASK: u16 = 0x21;

const NOP: u8 = 0x90;
const IRET: u8 = 0xCF;

/// The things a program's routine can be called about, as bits of
/// the mask it gives and the one it is handed.
const MOVED: u16 = 0x01;
const LEFT_PRESSED: u16 = 0x02;
const LEFT_RELEASED: u16 = 0x04;
const RIGHT_PRESSED: u16 = 0x08;
const RIGHT_RELEASED: u16 = 0x10;

/// Where the BIOS keeps the number of the video mode and how many
/// columns of text there are.
const VIDEO_MODE: u32 = 0x449;
const VIDEO_COLUMNS: u32 = 0x44A;

/// Where the BIOS keeps how far into video memory the page being
/// shown starts.
const VIDEO_PAGE_START: u32 = 0x44E;

/// Where the characters of the color text modes are, and those of
/// the monochrome one.
const COLOR_TEXT: u32 = 0xB8000;
const MONOCHROME_TEXT: u32 = 0xB0000;

/// How wide the driver's screen is, whatever the mode.
const WIDTH: i32 = 640;

/// What function 00h answers in `AX` when there is a mouse.
const INSTALLED: u16 = 0xFFFF;

/// How many buttons the mouse has.
const BUTTONS: u16 = 2;

/// The text cursor a reset chooses: keep the character and its
/// colors, then flip the colors.
const TEXT_SCREEN_MASK: u16 = 0xFFFF;
const TEXT_CURSOR_MASK: u16 = 0x7700;

/// What function 24h says: driver version 7.00, a serial mouse, on
/// interrupt request line 4.
const VERSION: u16 = 0x0700;
const SERIAL_MOUSE: u8 = 2;

/// A button of the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

impl MouseButton {
    fn number(self) -> usize {
        match self {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
        }
    }
}

/// How many times a button has gone one way since a program last
/// asked, and where the mouse was the last time it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Clicks {
    count: u16,
    x: i32,
    y: i32,
}

/// The shape of the cursor in graphics modes: sixteen rows of a mask
/// for what stays of the screen, sixteen of a mask for what is
/// flipped, and which dot of the shape is the one that points. The
/// leftmost dot of a row is the top bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shape {
    masks: [u16; 32],
    hot_spot: (i16, i16),
}

/// How many dots wide and tall the shape is.
const SHAPE_SIZE: i32 = 16;

/// The cursor a reset chooses for graphics modes, drawn here as it
/// looks: `#` is white, `.` is black, and the screen shows through
/// the rest. The tip, at the top left, is the hot spot.
const ARROW: [&[u8; 16]; 16] = [
    b".               ",
    b"..              ",
    b".#.             ",
    b".##.            ",
    b".###.           ",
    b".####.          ",
    b".#####.         ",
    b".######.        ",
    b".#######.       ",
    b".########.      ",
    b".#####.....     ",
    b".##.##.         ",
    b".#. .##.        ",
    b"..  .##.        ",
    b".    .##.       ",
    b"      ...       ",
];

impl Shape {
    /// The arrow, as the two masks: the screen is kept wherever the
    /// arrow is not, and flipped to white where the arrow is white.
    const fn arrow() -> Shape {
        let mut masks = [0; 32];
        let mut row = 0;
        while row < 16 {
            let mut dot = 0;
            while dot < 16 {
                let bit = 0x8000 >> dot;
                match ARROW[row][dot] {
                    b' ' => masks[row] |= bit,
                    b'#' => masks[16 + row] |= bit,
                    _ => {}
                }
                dot += 1;
            }
            row += 1;
        }
        Shape {
            masks,
            hot_spot: (0, 0),
        }
    }
}

/// A cursor the driver has drawn, and what it takes to undo it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Drawn {
    /// One character of a text mode: which column and row, where in
    /// memory its word is, what the word was and what it was made.
    Text {
        at: (i32, i32),
        address: u32,
        under: u16,
        drew: u16,
    },
    /// A square of dots whose top left dot is at `at`: the color
    /// each dot had and the color it was given, row by row.
    Dots {
        at: (i32, i32),
        under: Vec<u8>,
        drew: Vec<u8>,
    },
}

impl Drawn {
    fn at(&self) -> (i32, i32) {
        match self {
            Drawn::Text { at, .. } | Drawn::Dots { at, .. } => *at,
        }
    }
}

/// The mouse driver's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mouse {
    /// The video mode the limits below were worked out for.
    mode: u8,
    /// Where the mouse is, in dots of the driver's screen.
    x: i32,
    y: i32,
    /// The least and most `x` and `y` can be.
    range_x: (i32, i32),
    range_y: (i32, i32),
    /// How far the mouse has moved, in mickeys, since a program last
    /// asked.
    mickeys: (i16, i16),
    /// Movement that has not yet added up to a dot, in eighths of a
    /// mickey.
    spare: (i32, i32),
    /// How many mickeys move the mouse eight dots, across and down.
    ratio: (i32, i32),
    /// Which buttons are down: bit 0 the left, bit 1 the right.
    buttons: u16,
    presses: [Clicks; 2],
    releases: [Clicks; 2],
    /// Zero when the cursor is shown, and one less for every time it
    /// has been hidden since.
    hidden: i16,
    /// The text cursor: whether it is the adapter's own, and the two
    /// masks or the two scan lines.
    hardware_text_cursor: bool,
    text_cursor: (u16, u16),
    graphics_cursor: Shape,
    /// What a program wants its routine called about, and the
    /// segment and offset of the routine. A mask of zero is no
    /// routine.
    call_mask: u16,
    routine: (u16, u16),
    /// What has happened that the routine has not been called about
    /// yet.
    happened: u16,
    /// The cursor as it is in video memory now, if it is there.
    drawn: Option<Drawn>,
    /// Whether the cursor's shape has changed since it was drawn.
    reshaped: bool,
}

impl Mouse {
    /// A driver that has just been loaded.
    pub fn new() -> Mouse {
        let mut mouse = Mouse {
            mode: 0x03,
            x: 0,
            y: 0,
            range_x: (0, 0),
            range_y: (0, 0),
            mickeys: (0, 0),
            spare: (0, 0),
            ratio: (8, 16),
            buttons: 0,
            presses: [Clicks::default(); 2],
            releases: [Clicks::default(); 2],
            hidden: -1,
            hardware_text_cursor: false,
            text_cursor: (TEXT_SCREEN_MASK, TEXT_CURSOR_MASK),
            graphics_cursor: Shape::arrow(),
            call_mask: 0,
            routine: (0, 0),
            happened: 0,
            drawn: None,
            reshaped: false,
        };
        mouse.fit_screen();
        mouse
    }

    /// Writes the driver's entry points into the ROM.
    pub fn install(mem: &mut Memory) {
        let rom = |offset| physical_address(crate::bios::SEGMENT, offset);
        mem.load(rom(ENTRY), &[NOP, IRET]);
        mem.load(
            rom(INTERRUPT),
            &[
                0x50, // PUSH AX
                0x53, // PUSH BX
                0x51, // PUSH CX
                0x52, // PUSH DX
                0x56, // PUSH SI
                0x57, // PUSH DI
                0x55, // PUSH BP
                0x1E, // PUSH DS
                0x06, // PUSH ES
                NOP,  // the entry point
                0xB0, // MOV AL, 20h      ; end of interrupt
                0x20,
                0xE6, // OUT 20h, AL
                CONTROLLER_COMMAND,
                0x07, // POP ES
                0x1F, // POP DS
                0x5D, // POP BP
                0x5F, // POP DI
                0x5E, // POP SI
                0x5A, // POP DX
                0x59, // POP CX
                0x5B, // POP BX
                0x58, // POP AX
                IRET,
            ],
        );
    }

    /// What the driver does when it is loaded, once the BIOS has set
    /// the machine up: points the mouse's interrupt at its routine
    /// and unmasks the mouse's line at the interrupt controller.
    pub fn start(mem: &mut Memory, ports: &mut impl IoBus) {
        let vector = u32::from(REQUEST_INTERRUPT) * 4;
        mem.write_u16(vector, INTERRUPT);
        mem.write_u16(vector + 2, crate::bios::SEGMENT);
        let mask = ports.read_u8(CONTROLLER_MASK);
        ports.write_u8(CONTROLLER_MASK, mask & !(1 << REQUEST_LINE));
    }

    /// Whether something has happened that a program's routine is to
    /// be called about, which is when the mouse's interrupt request
    /// line is high.
    pub fn wants_attention(&self) -> bool {
        self.happened != 0
    }

    /// The entry point in the middle of the interrupt routine. If
    /// there is news for a program's routine, the registers get it
    /// and the processor goes there, with the rest of the interrupt
    /// routine as the place to return to.
    ///
    /// The routine gets what happened in `AX`, the buttons in `BX`,
    /// where the mouse is in `CX` and `DX`, and how far it has moved
    /// in `SI` and `DI`. It is reached as a far call and ends with a
    /// far return.
    pub fn interrupt(&mut self, cpu: &mut Cpu, mem: &mut Memory) {
        self.watch_mode(mem);
        let happened = std::mem::take(&mut self.happened) & self.call_mask;
        if happened == 0 {
            return;
        }
        let (cells_x, cells_y) = cells(mem);
        cpu.regs.set16(Reg16::AX, happened);
        cpu.regs.set16(Reg16::BX, self.buttons);
        cpu.regs
            .set16(Reg16::CX, (self.x / cells_x * cells_x) as u16);
        cpu.regs
            .set16(Reg16::DX, (self.y / cells_y * cells_y) as u16);
        cpu.regs.set16(Reg16::SI, self.mickeys.0 as u16);
        cpu.regs.set16(Reg16::DI, self.mickeys.1 as u16);

        // A far call: the segment and then the offset to come back
        // to go on the stack.
        let stack = cpu.regs.seg(SegReg::SS);
        let mut top = cpu.regs.get16(Reg16::SP);
        for word in [cpu.regs.seg(SegReg::CS), cpu.ip] {
            top = top.wrapping_sub(2);
            mem.write_u16(physical_address(stack, top), word);
        }
        cpu.regs.set16(Reg16::SP, top);
        cpu.regs.set_seg(SegReg::CS, self.routine.0);
        cpu.ip = self.routine.1;
    }

    /// Brings the cursor in video memory up to date: takes it away
    /// if it is hidden or in the wrong place or the wrong shape, and
    /// draws it if it is to be seen and is not there.
    pub fn draw_cursor(&mut self, mem: &mut Memory) {
        self.watch_mode(mem);
        let shown = self.hidden == 0;
        let picture = dots::picture(mem);
        let (cells_x, cells_y) = cells(mem);
        let (column, row) = (self.x / cells_x, self.y / cells_y);
        let at = match picture {
            Some(_) => (
                column - i32::from(self.graphics_cursor.hot_spot.0),
                row - i32::from(self.graphics_cursor.hot_spot.1),
            ),
            None => (column, row),
        };
        match &self.drawn {
            Some(drawn) if shown && !self.reshaped && drawn.at() == at => return,
            None if !shown => return,
            _ => {}
        }

        self.erase(mem);
        self.reshaped = false;
        if !shown {
            return;
        }
        self.drawn = match picture {
            Some(picture) => Some(self.draw_shape(mem, picture, at)),
            None => self.draw_character(mem, at),
        };
    }

    /// Draws the text cursor over the character at a column and row.
    /// The adapter's own cursor is not drawn here, and a place that
    /// is off the screen has nothing to draw on.
    fn draw_character(&self, mem: &mut Memory, at: (i32, i32)) -> Option<Drawn> {
        let columns = i32::from(mem.read_u16(VIDEO_COLUMNS));
        if self.hardware_text_cursor || at.0 >= columns {
            return None;
        }
        let text = if mem.read_u8(VIDEO_MODE) == 0x07 {
            MONOCHROME_TEXT
        } else {
            COLOR_TEXT
        };
        let page = u32::from(mem.read_u16(VIDEO_PAGE_START));
        let address = text + page + (at.1 * columns + at.0) as u32 * 2;
        let under = mem.read_u16(address);
        let drew = under & self.text_cursor.0 ^ self.text_cursor.1;
        mem.write_u16(address, drew);
        Some(Drawn::Text {
            at,
            address,
            under,
            drew,
        })
    }

    /// Draws the graphics cursor with its top left dot at `at`. Dots
    /// of it that are off the picture are left out.
    fn draw_shape(&self, mem: &mut Memory, picture: Picture, at: (i32, i32)) -> Drawn {
        let white = match picture.depth() {
            8 => 0x0F,
            depth => (1 << depth) - 1,
        };
        let masks = &self.graphics_cursor.masks;
        let mut under = Vec::with_capacity(256);
        let mut drew = Vec::with_capacity(256);
        for (dot, x, y) in square(picture, at) {
            let (Some(x), Some(y)) = (x, y) else {
                under.push(0);
                drew.push(0);
                continue;
            };
            let (row, bit) = (dot / 16, 0x8000 >> (dot % 16));
            let old = picture.read(mem, x, y);
            let kept = if masks[row] & bit != 0 { old } else { 0 };
            let new = if masks[16 + row] & bit != 0 {
                kept ^ white
            } else {
                kept
            };
            if new != old {
                picture.write(mem, x, y, new);
            }
            under.push(old);
            drew.push(new);
        }
        Drawn::Dots { at, under, drew }
    }

    /// Takes the cursor out of video memory, putting back what was
    /// under it wherever what the driver drew is still there.
    fn erase(&mut self, mem: &mut Memory) {
        match self.drawn.take() {
            Some(Drawn::Text {
                address,
                under,
                drew,
                ..
            }) => {
                if mem.read_u16(address) == drew {
                    mem.write_u16(address, under);
                }
            }
            Some(Drawn::Dots { at, under, drew }) => {
                let Some(picture) = dots::picture(mem) else {
                    return;
                };
                for (dot, x, y) in square(picture, at) {
                    let (Some(x), Some(y)) = (x, y) else {
                        continue;
                    };
                    if drew[dot] != under[dot] && picture.read(mem, x, y) == drew[dot] {
                        picture.write(mem, x, y, under[dot]);
                    }
                }
            }
            None => {}
        }
    }

    /// Notes that something happened, if a program's routine is to
    /// be called about that kind of thing.
    fn note(&mut self, what: u16) {
        self.happened |= what & self.call_mask;
    }

    /// The mouse moved: `dx` mickeys to the right and `dy` down.
    pub fn motion(&mut self, mem: &Memory, dx: i16, dy: i16) {
        self.watch_mode(mem);
        self.mickeys.0 = self.mickeys.0.wrapping_add(dx);
        self.mickeys.1 = self.mickeys.1.wrapping_add(dy);

        // Eight dots for every `ratio` mickeys, keeping what is left
        // over for next time.
        self.spare.0 += i32::from(dx) * 8;
        self.spare.1 += i32::from(dy) * 8;
        self.x += self.spare.0 / self.ratio.0;
        self.y += self.spare.1 / self.ratio.1;
        self.spare.0 %= self.ratio.0;
        self.spare.1 %= self.ratio.1;
        self.keep_in_range();
        if dx != 0 || dy != 0 {
            self.note(MOVED);
        }
    }

    /// A button went down or came up.
    pub fn button(&mut self, mem: &Memory, button: MouseButton, pressed: bool) {
        self.watch_mode(mem);
        let bit = 1 << button.number();
        if (self.buttons & bit != 0) == pressed {
            return;
        }
        self.buttons ^= bit;
        let clicks = if pressed {
            &mut self.presses[button.number()]
        } else {
            &mut self.releases[button.number()]
        };
        clicks.count = clicks.count.saturating_add(1);
        (clicks.x, clicks.y) = (self.x, self.y);
        self.note(match (button, pressed) {
            (MouseButton::Left, true) => LEFT_PRESSED,
            (MouseButton::Left, false) => LEFT_RELEASED,
            (MouseButton::Right, true) => RIGHT_PRESSED,
            (MouseButton::Right, false) => RIGHT_RELEASED,
        });
    }

    /// Interrupt 33h. The function is in `AX`. One the driver does
    /// not have returns with nothing changed.
    pub fn call(&mut self, cpu: &mut Cpu, mem: &Memory) {
        self.watch_mode(mem);
        let es = cpu.regs.seg(SegReg::ES);
        let (bx, cx, dx) = (
            cpu.regs.get16(Reg16::BX),
            cpu.regs.get16(Reg16::CX),
            cpu.regs.get16(Reg16::DX),
        );
        let (cells_x, cells_y) = cells(mem);

        match cpu.regs.get16(Reg16::AX) {
            // Reset, and say whether there is a mouse. Function 21h
            // is the same without touching the hardware, and there
            // is none to touch.
            0x00 | 0x21 => {
                self.reset();
                cpu.regs.set16(Reg16::AX, INSTALLED);
                cpu.regs.set16(Reg16::BX, BUTTONS);
            }
            // Show the cursor: one step back toward shown.
            0x01 => self.hidden = (self.hidden + 1).min(0),
            // Hide it: one step further from shown.
            0x02 => self.hidden = self.hidden.saturating_sub(1),
            // Where the mouse is and which buttons are down.
            0x03 => {
                cpu.regs.set16(Reg16::BX, self.buttons);
                cpu.regs
                    .set16(Reg16::CX, (self.x / cells_x * cells_x) as u16);
                cpu.regs
                    .set16(Reg16::DX, (self.y / cells_y * cells_y) as u16);
            }
            // Put the mouse somewhere.
            0x04 => {
                self.x = i32::from(cx as i16);
                self.y = i32::from(dx as i16);
                self.spare = (0, 0);
                self.keep_in_range();
            }
            // How many times a button has gone down, or come up,
            // since this was last asked, and where it last did.
            function @ (0x05 | 0x06) => {
                cpu.regs.set16(Reg16::AX, self.buttons);
                let kept = if function == 0x05 {
                    &mut self.presses
                } else {
                    &mut self.releases
                };
                let clicks = match kept.get_mut(usize::from(bx)) {
                    Some(clicks) => std::mem::take(clicks),
                    None => Clicks::default(),
                };
                cpu.regs.set16(Reg16::BX, clicks.count);
                cpu.regs
                    .set16(Reg16::CX, (clicks.x / cells_x * cells_x) as u16);
                cpu.regs
                    .set16(Reg16::DX, (clicks.y / cells_y * cells_y) as u16);
            }
            // The limits across, and down. Given the wrong way
            // around, they are swapped.
            function @ (0x07 | 0x08) => {
                let (one, other) = (i32::from(cx as i16), i32::from(dx as i16));
                let range = (one.min(other), one.max(other));
                if function == 0x07 {
                    self.range_x = range;
                } else {
                    self.range_y = range;
                }
                self.keep_in_range();
            }
            // The cursor for graphics modes: the hot spot, and the
            // two masks at ES:DX.
            0x09 => {
                let masks = physical_address(es, dx);
                // Only the low byte of each part of the hot spot
                // counts, as the list notes of Microsoft's driver.
                self.graphics_cursor = Shape {
                    masks: std::array::from_fn(|row| mem.read_u16(masks + row as u32 * 2)),
                    hot_spot: (i16::from(bx as u8 as i8), i16::from(cx as u8 as i8)),
                };
                self.reshaped = true;
            }
            // The cursor for text modes.
            0x0A => {
                self.hardware_text_cursor = bx != 0;
                self.text_cursor = (cx, dx);
                self.reshaped = true;
            }
            // How far the mouse has moved since this was last asked.
            0x0B => {
                cpu.regs.set16(Reg16::CX, self.mickeys.0 as u16);
                cpu.regs.set16(Reg16::DX, self.mickeys.1 as u16);
                self.mickeys = (0, 0);
            }
            // A routine at ES:DX to call when something in the mask
            // in CX happens. A mask of zero takes the routine away.
            0x0C => {
                self.call_mask = cx;
                self.routine = (es, dx);
                self.happened = 0;
            }
            // The same, handing back the mask and routine there were
            // before.
            0x14 => {
                cpu.regs.set16(Reg16::CX, self.call_mask);
                cpu.regs.set16(Reg16::DX, self.routine.1);
                cpu.regs.set_seg(SegReg::ES, self.routine.0);
                self.call_mask = cx;
                self.routine = (es, dx);
                self.happened = 0;
            }
            // How many mickeys move the mouse eight dots. None at all
            // is not a ratio, and is ignored.
            0x0F => {
                if cx != 0 && dx != 0 {
                    self.ratio = (i32::from(cx), i32::from(dx));
                    self.spare = (0, 0);
                }
            }
            // What driver this is.
            0x24 => {
                cpu.regs.set16(Reg16::BX, VERSION);
                cpu.regs
                    .set16(Reg16::CX, u16::from_be_bytes([SERIAL_MOUSE, REQUEST_LINE]));
            }
            _ => {}
        }
    }

    /// Puts everything back as a newly loaded driver has it, for the
    /// video mode the machine is in.
    fn reset(&mut self) {
        *self = Mouse {
            mode: self.mode,
            // A reset does not let go of a button that is held.
            buttons: self.buttons,
            // The cursor is still on the screen until it is next
            // brought up to date, which takes it away.
            drawn: self.drawn.take(),
            ..Mouse::new()
        };
        self.fit_screen();
    }

    /// Notices that the video mode has changed, and starts over with
    /// the new screen: limits at its edges, the mouse in the middle,
    /// the cursor hidden.
    fn watch_mode(&mut self, mem: &Memory) {
        let mode = mem.read_u8(VIDEO_MODE);
        if mode != self.mode {
            self.mode = mode;
            self.hidden = -1;
            // Setting a mode clears the screen, cursor and all.
            self.drawn = None;
            self.fit_screen();
        }
    }

    /// Sets the limits to the edges of the screen and puts the mouse
    /// in the middle of it.
    fn fit_screen(&mut self) {
        let height = match self.mode {
            0x0F | 0x10 => 350,
            0x11 | 0x12 => 480,
            _ => 200,
        };
        self.range_x = (0, WIDTH - 1);
        self.range_y = (0, height - 1);
        (self.x, self.y) = (WIDTH / 2, height / 2);
        self.spare = (0, 0);
    }

    fn keep_in_range(&mut self) {
        self.x = self.x.clamp(self.range_x.0, self.range_x.1);
        self.y = self.y.clamp(self.range_y.0, self.range_y.1);
    }
}

/// The dots of a square the size of the cursor's shape whose top left
/// dot is at `at`, row by row: each one's number, and where it is
/// across and down, or nothing if that is off the picture.
fn square(
    picture: Picture,
    at: (i32, i32),
) -> impl Iterator<Item = (usize, Option<u16>, Option<u16>)> {
    let (width, height) = picture.size();
    (0..SHAPE_SIZE * SHAPE_SIZE).map(move |dot| {
        let (x, y) = (at.0 + dot % SHAPE_SIZE, at.1 + dot / SHAPE_SIZE);
        (
            dot as usize,
            (0..width).contains(&x).then_some(x as u16),
            (0..height).contains(&y).then_some(y as u16),
        )
    })
}

/// How many dots of the driver's screen one dot or character of the
/// video mode covers, across and down.
fn cells(mem: &Memory) -> (i32, i32) {
    match mem.read_u8(VIDEO_MODE) {
        // Text: a character is eight lines of the 200, and eight or
        // sixteen dots of the 640.
        0x00..=0x03 | 0x07 => {
            if mem.read_u16(VIDEO_COLUMNS) == 40 {
                (16, 8)
            } else {
                (8, 8)
            }
        }
        // Graphics 320 dots across.
        0x04 | 0x05 | 0x0D | 0x13 => (2, 1),
        _ => (1, 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// A driver, a processor and memory, with the BIOS's note of the
    /// video mode set.
    fn set_up(mode: u8, columns: u16) -> (Mouse, Cpu, Memory) {
        let mut mem = Memory::new();
        mem.write_u8(VIDEO_MODE, mode);
        mem.write_u16(VIDEO_COLUMNS, columns);
        let mut mouse = Mouse::new();
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        call(&mut mouse, &mut cpu, &mem, [0, 0, 0, 0]);
        (mouse, cpu, mem)
    }

    fn text() -> (Mouse, Cpu, Memory) {
        set_up(0x03, 80)
    }

    /// Calls the driver with `AX`, `BX`, `CX` and `DX` and returns
    /// what they hold afterward.
    fn call(mouse: &mut Mouse, cpu: &mut Cpu, mem: &Memory, registers: [u16; 4]) -> [u16; 4] {
        let names = [Reg16::AX, Reg16::BX, Reg16::CX, Reg16::DX];
        for (name, value) in names.into_iter().zip(registers) {
            cpu.regs.set16(name, value);
        }
        mouse.call(cpu, mem);
        names.map(|name| cpu.regs.get16(name))
    }

    /// Where function 03h says the mouse is, and the buttons.
    fn place(mouse: &mut Mouse, cpu: &mut Cpu, mem: &Memory) -> (u16, u16, u16) {
        let [_, buttons, x, y] = call(mouse, cpu, mem, [3, 0, 0, 0]);
        (x, y, buttons)
    }

    /// Hands the driver a routine at 2000:0100 to call about the
    /// things in `mask`.
    fn watching(mask: u16) -> (Mouse, Cpu, Memory) {
        let (mut mouse, mut cpu, mem) = text();
        cpu.regs.set_seg(SegReg::ES, 0x2000);
        call(&mut mouse, &mut cpu, &mem, [0x0C, 0, mask, 0x0100]);
        (mouse, cpu, mem)
    }

    /// Puts the processor where it is when the interrupt routine
    /// reaches its entry point, and runs the entry point.
    fn interrupt(mouse: &mut Mouse, cpu: &mut Cpu, mem: &mut Memory) {
        cpu.regs.set_seg(SegReg::CS, crate::bios::SEGMENT);
        cpu.ip = INTERRUPT_ENTRY + 1;
        cpu.regs.set_seg(SegReg::SS, 0x3000);
        cpu.regs.set16(Reg16::SP, 0x0200);
        mouse.interrupt(cpu, mem);
    }

    #[test]
    fn the_interrupt_routine_saves_the_registers_around_its_entry_point() {
        let mut mem = Memory::new();
        crate::bios::install(&mut mem);
        Mouse::install(&mut mem);
        let at = |offset: u16| mem.read_u8(physical_address(crate::bios::SEGMENT, offset));
        let routine: Vec<u8> = (0..24).map(|i| at(INTERRUPT + i)).collect();
        assert_eq!(
            routine,
            [
                0x50, 0x53, 0x51, 0x52, 0x56, 0x57, 0x55, 0x1E, 0x06, // the pushes
                0x90, // the entry point
                0xB0, 0x20, 0xE6, 0x20, // end of interrupt
                0x07, 0x1F, 0x5D, 0x5F, 0x5E, 0x5A, 0x59, 0x5B, 0x58, // the pops
                0xCF,
            ]
        );
        assert_eq!(at(INTERRUPT_ENTRY), 0x90);
    }

    #[test]
    fn starting_points_the_interrupt_at_the_routine_and_unmasks_the_line() {
        let mut mem = Memory::new();
        let mut ports = crate::io::Ports::new();
        ports.write_u8(0x21, 0xFC);
        Mouse::start(&mut mem, &mut ports);
        assert_eq!(mem.read_u16(0x0C * 4), INTERRUPT);
        assert_eq!(mem.read_u16(0x0C * 4 + 2), 0xF000);
        assert_eq!(ports.read_u8(0x21), 0xEC);
    }

    #[test]
    fn with_no_routine_nothing_wants_attention() {
        let (mut mouse, _, mem) = text();
        mouse.motion(&mem, 5, 5);
        mouse.button(&mem, MouseButton::Left, true);
        assert!(!mouse.wants_attention());
    }

    #[test]
    fn a_routine_is_called_only_about_what_it_asked_for() {
        // Presses of either button, and nothing else.
        let (mut mouse, _, mem) = watching(LEFT_PRESSED | RIGHT_PRESSED);
        mouse.motion(&mem, 5, 5);
        assert!(!mouse.wants_attention());
        mouse.button(&mem, MouseButton::Left, true);
        assert!(mouse.wants_attention());
    }

    #[test]
    fn a_mouse_that_did_not_move_has_not_moved() {
        let (mut mouse, _, mem) = watching(MOVED);
        mouse.motion(&mem, 0, 0);
        assert!(!mouse.wants_attention());
        mouse.motion(&mem, 0, -1);
        assert!(mouse.wants_attention());
    }

    #[test]
    fn the_routine_is_reached_as_a_far_call_with_the_news_in_the_registers() {
        let (mut mouse, mut cpu, mut mem) = watching(0x1F);
        mouse.motion(&mem, -100, 32);
        mouse.button(&mem, MouseButton::Right, true);
        interrupt(&mut mouse, &mut cpu, &mut mem);

        assert_eq!(cpu.regs.get16(Reg16::AX), MOVED | RIGHT_PRESSED);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0b10);
        // From the middle, 320 and 100: 100 dots left and 16 down.
        assert_eq!(cpu.regs.get16(Reg16::CX), 216);
        assert_eq!(cpu.regs.get16(Reg16::DX), 112);
        assert_eq!(cpu.regs.get16(Reg16::SI) as i16, -100);
        assert_eq!(cpu.regs.get16(Reg16::DI), 32);

        assert_eq!((cpu.regs.seg(SegReg::CS), cpu.ip), (0x2000, 0x0100));
        // The way back: the offset on top, the segment under it.
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x01FC);
        assert_eq!(mem.read_u16(0x301FC), INTERRUPT_ENTRY + 1);
        assert_eq!(mem.read_u16(0x301FE), 0xF000);
        assert!(!mouse.wants_attention());
    }

    #[test]
    fn being_told_does_not_use_up_the_counts_a_program_can_ask_for() {
        let (mut mouse, mut cpu, mut mem) = watching(0x1F);
        mouse.motion(&mem, 7, 3);
        mouse.button(&mem, MouseButton::Left, true);
        interrupt(&mut mouse, &mut cpu, &mut mem);
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [0x0B, 0, 0, 0]),
            [0x0B, 0, 7, 3]
        );
        let [_, presses, ..] = call(&mut mouse, &mut cpu, &mem, [0x05, 0, 0, 0]);
        assert_eq!(presses, 1);
    }

    #[test]
    fn an_interrupt_with_no_news_goes_straight_on() {
        let (mut mouse, mut cpu, mut mem) = watching(MOVED);
        interrupt(&mut mouse, &mut cpu, &mut mem);
        assert_eq!(
            (cpu.regs.seg(SegReg::CS), cpu.ip),
            (0xF000, INTERRUPT_ENTRY + 1)
        );
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0200);
    }

    #[test]
    fn taking_the_routine_away_drops_the_news_it_was_waiting_for() {
        let (mut mouse, mut cpu, mem) = watching(MOVED);
        mouse.motion(&mem, 1, 0);
        call(&mut mouse, &mut cpu, &mem, [0x0C, 0, 0, 0]);
        assert!(!mouse.wants_attention());
        mouse.motion(&mem, 1, 0);
        assert!(!mouse.wants_attention());
    }

    #[test]
    fn a_reset_takes_the_routine_away() {
        let (mut mouse, mut cpu, mem) = watching(MOVED);
        mouse.motion(&mem, 1, 0);
        call(&mut mouse, &mut cpu, &mem, [0, 0, 0, 0]);
        assert!(!mouse.wants_attention());
        mouse.motion(&mem, 1, 0);
        assert!(!mouse.wants_attention());
    }

    #[test]
    fn routines_can_be_exchanged() {
        let (mut mouse, mut cpu, mut mem) = watching(MOVED);
        cpu.regs.set_seg(SegReg::ES, 0x4000);
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [0x14, 9, LEFT_RELEASED, 0x0555]),
            [0x14, 9, MOVED, 0x0100]
        );
        assert_eq!(cpu.regs.seg(SegReg::ES), 0x2000);

        // The new one is in place.
        mouse.button(&mem, MouseButton::Left, true);
        mouse.button(&mem, MouseButton::Left, false);
        interrupt(&mut mouse, &mut cpu, &mut mem);
        assert_eq!(cpu.regs.get16(Reg16::AX), LEFT_RELEASED);
        assert_eq!((cpu.regs.seg(SegReg::CS), cpu.ip), (0x4000, 0x0555));
    }

    // --- The cursor -------------------------------------------------

    /// Calls the driver and then brings the cursor up to date, as
    /// the emulator does.
    fn act(mouse: &mut Mouse, cpu: &mut Cpu, mem: &mut Memory, registers: [u16; 4]) {
        call(mouse, cpu, mem, registers);
        mouse.draw_cursor(mem);
    }

    fn moved(mouse: &mut Mouse, mem: &mut Memory, dx: i16, dy: i16) {
        mouse.motion(mem, dx, dy);
        mouse.draw_cursor(mem);
    }

    /// The word of video memory for a column and row of text.
    fn cell(mem: &Memory, column: u32, row: u32) -> u16 {
        let columns = u32::from(mem.read_u16(VIDEO_COLUMNS));
        mem.read_u16(COLOR_TEXT + (row * columns + column) * 2)
    }

    /// A text screen full of gray-on-black letter As, with the
    /// driver reset.
    fn page_of_text() -> (Mouse, Cpu, Memory) {
        let (mouse, cpu, mut mem) = text();
        for place in 0..2000 {
            mem.write_u16(COLOR_TEXT + place * 2, 0x0741);
        }
        (mouse, cpu, mem)
    }

    #[test]
    fn nothing_is_drawn_until_the_cursor_is_shown() {
        let (mut mouse, _, mut mem) = page_of_text();
        moved(&mut mouse, &mut mem, 8, 0);
        assert!((0..2000).all(|place| mem.read_u16(COLOR_TEXT + place * 2) == 0x0741));
    }

    #[test]
    fn the_text_cursor_flips_the_colors_of_the_character_it_is_on() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // The middle of the screen is column 40 of row 12.
        assert_eq!(cell(&mem, 40, 12), 0x7041);
        assert_eq!(cell(&mem, 39, 12), 0x0741);
        assert_eq!(cell(&mem, 41, 12), 0x0741);

        act(&mut mouse, &mut cpu, &mut mem, [2, 0, 0, 0]);
        assert_eq!(cell(&mem, 40, 12), 0x0741);
    }

    #[test]
    fn a_cursor_hidden_twice_takes_two_shows_to_come_back() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        act(&mut mouse, &mut cpu, &mut mem, [2, 0, 0, 0]);
        act(&mut mouse, &mut cpu, &mut mem, [2, 0, 0, 0]);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        assert_eq!(cell(&mem, 40, 12), 0x0741);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        assert_eq!(cell(&mem, 40, 12), 0x7041);
    }

    #[test]
    fn the_text_cursor_follows_the_mouse_and_cleans_up_behind_it() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // Less than a character's worth of movement changes nothing.
        moved(&mut mouse, &mut mem, 3, 0);
        assert_eq!(cell(&mem, 40, 12), 0x7041);
        // Sixteen dots right and sixteen down: two columns, two rows.
        moved(&mut mouse, &mut mem, 13, 32);
        assert_eq!(cell(&mem, 40, 12), 0x0741);
        assert_eq!(cell(&mem, 42, 14), 0x7041);
        // And put somewhere outright.
        act(&mut mouse, &mut cpu, &mut mem, [4, 0, 0, 0]);
        assert_eq!(cell(&mem, 42, 14), 0x0741);
        assert_eq!(cell(&mem, 0, 0), 0x7041);
    }

    #[test]
    fn the_text_cursor_finds_its_place_in_forty_columns() {
        let (mut mouse, mut cpu, mut mem) = set_up(0x01, 40);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // 320 across is column 20 when a column is sixteen wide.
        assert_eq!(cell(&mem, 20, 12), 0x7700);
    }

    #[test]
    fn the_text_cursor_is_drawn_on_the_page_being_shown() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        mem.write_u16(VIDEO_PAGE_START, 0x1000);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        assert_eq!(cell(&mem, 40, 12), 0x0741);
        assert_eq!(
            mem.read_u16(COLOR_TEXT + 0x1000 + (12 * 80 + 40) * 2),
            0x7700
        );
    }

    #[test]
    fn a_program_chooses_the_masks_of_the_text_cursor() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // Keep nothing, and put a white-on-red diamond there. The
        // cursor is showing, so it changes at once.
        act(&mut mouse, &mut cpu, &mut mem, [0x0A, 0, 0x0000, 0x4F04]);
        assert_eq!(cell(&mem, 40, 12), 0x4F04);
        act(&mut mouse, &mut cpu, &mut mem, [2, 0, 0, 0]);
        assert_eq!(cell(&mem, 40, 12), 0x0741);
    }

    #[test]
    fn the_adapters_own_cursor_is_not_drawn_in_video_memory() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [0x0A, 1, 6, 7]);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        assert_eq!(cell(&mem, 40, 12), 0x0741);
    }

    #[test]
    fn what_a_program_wrote_over_the_cursor_is_left_alone() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        mem.write_u16(COLOR_TEXT + (12 * 80 + 40) * 2, 0x1E42);
        moved(&mut mouse, &mut mem, 8, 0);
        assert_eq!(cell(&mem, 40, 12), 0x1E42);
        assert_eq!(cell(&mem, 41, 12), 0x7041);
    }

    #[test]
    fn a_reset_takes_the_cursor_off_the_screen() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        act(&mut mouse, &mut cpu, &mut mem, [0, 0, 0, 0]);
        assert_eq!(cell(&mem, 40, 12), 0x0741);
    }

    #[test]
    fn a_new_video_mode_has_no_cursor_to_clean_up() {
        let (mut mouse, mut cpu, mut mem) = page_of_text();
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // Setting a mode clears the screen. What the driver saved
        // must not come back onto the new one.
        mem.write_u8(VIDEO_MODE, 0x01);
        mem.write_u16(VIDEO_COLUMNS, 40);
        for place in 0..2000 {
            mem.write_u16(COLOR_TEXT + place * 2, 0x0720);
        }
        moved(&mut mouse, &mut mem, 1, 0);
        assert!((0..2000).all(|place| mem.read_u16(COLOR_TEXT + place * 2) == 0x0720));
    }

    /// A machine in a graphics mode, its picture filled with color
    /// 5 where the cursor will go, and the driver reset.
    fn page_of_dots(mode: u8) -> (Mouse, Cpu, Memory, Picture) {
        let mut mem = Memory::new();
        let mut ports = crate::io::Ports::new();
        crate::bios::install(&mut mem);
        crate::bios::console::set_mode(&mut mem, &mut ports, mode);
        let picture = dots::picture(&mem).unwrap();
        let (width, height) = picture.size();
        for y in 0..height as u16 {
            for x in 0..width as u16 {
                picture.write(&mut mem, x, y, 5);
            }
        }
        let mut mouse = Mouse::new();
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        call(&mut mouse, &mut cpu, &mem, [0, 0, 0, 0]);
        (mouse, cpu, mem, picture)
    }

    /// The colors of the dots from `x` on in a row.
    fn dots_at<const N: usize>(mem: &Memory, picture: Picture, x: u16, y: u16) -> [u8; N] {
        std::array::from_fn(|dot| picture.read(mem, x + dot as u16, y))
    }

    #[test]
    fn the_arrow_is_white_with_a_black_edge_and_points_with_its_tip() {
        let arrow = Shape::arrow();
        assert_eq!(arrow.hot_spot, (0, 0));
        // The top row is one black dot, the third is black, white,
        // black, and the rest of each shows the screen.
        assert_eq!(arrow.masks[0], 0x7FFF);
        assert_eq!(arrow.masks[16], 0x0000);
        assert_eq!(arrow.masks[2], 0x1FFF);
        assert_eq!(arrow.masks[18], 0x4000);
    }

    #[test]
    fn the_arrow_is_drawn_in_256_colors_and_taken_away_again() {
        let (mut mouse, mut cpu, mut mem, picture) = page_of_dots(0x13);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // The middle of the driver's screen, 320 and 100, is dot 160
        // of line 100. The tip is there.
        assert_eq!(dots_at(&mem, picture, 159, 100), [5, 0, 5, 5]);
        assert_eq!(dots_at(&mem, picture, 159, 103), [5, 0, 15, 15, 0, 5]);

        act(&mut mouse, &mut cpu, &mut mem, [2, 0, 0, 0]);
        let (width, height) = picture.size();
        assert!(
            (0..height as u16).all(|y| (0..width as u16).all(|x| picture.read(&mem, x, y) == 5))
        );
    }

    #[test]
    fn the_arrow_is_drawn_in_sixteen_colors() {
        let (mut mouse, mut cpu, mut mem, picture) = page_of_dots(0x12);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // 640 by 480: the middle is dot 320 of line 240.
        assert_eq!(dots_at(&mem, picture, 319, 243), [5, 0, 15, 15, 0, 5]);
        moved(&mut mouse, &mut mem, 8, 0);
        assert_eq!(dots_at(&mem, picture, 319, 243), [5; 6]);
        assert_eq!(dots_at(&mem, picture, 327, 243), [5, 0, 15, 15, 0, 5]);
    }

    #[test]
    fn the_arrow_is_drawn_in_four_colors() {
        let (mut mouse, mut cpu, mut mem, picture) = page_of_dots(0x04);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // Color 5 is color 1 where a dot has two bits, and white is
        // color 3.
        assert_eq!(dots_at(&mem, picture, 159, 103), [1, 0, 3, 3, 0, 1]);
    }

    #[test]
    fn a_program_chooses_the_shape_and_where_it_points() {
        let (mut mouse, mut cpu, mut mem, picture) = page_of_dots(0x13);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // Keep everything and flip all of it: a square that turns
        // color 5 into color 10, around the dot the mouse is on.
        for word in 0..32 {
            mem.write_u16(0x20000 + word * 2, 0xFFFF);
        }
        cpu.regs.set_seg(SegReg::ES, 0x2000);
        act(&mut mouse, &mut cpu, &mut mem, [9, 8, 8, 0]);
        assert_eq!(dots_at(&mem, picture, 151, 100), [5, 10, 10]);
        assert_eq!(dots_at(&mem, picture, 166, 100), [10, 10, 5]);
        assert_eq!(dots_at(&mem, picture, 160, 91), [5]);
        assert_eq!(dots_at(&mem, picture, 160, 92), [10]);
        assert_eq!(dots_at(&mem, picture, 160, 107), [10]);
        assert_eq!(dots_at(&mem, picture, 160, 108), [5]);
    }

    #[test]
    fn a_shape_that_hangs_off_the_picture_is_cut_at_the_edge() {
        let (mut mouse, mut cpu, mut mem, picture) = page_of_dots(0x13);
        for word in 0..32 {
            mem.write_u16(0x20000 + word * 2, 0xFFFF);
        }
        cpu.regs.set_seg(SegReg::ES, 0x2000);
        act(&mut mouse, &mut cpu, &mut mem, [9, 8, 8, 0]);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        // Top left, then bottom right.
        act(&mut mouse, &mut cpu, &mut mem, [4, 0, 0, 0]);
        assert_eq!(dots_at(&mem, picture, 0, 0), [10; 8]);
        assert_eq!(dots_at(&mem, picture, 8, 0), [5]);
        assert_eq!(dots_at(&mem, picture, 0, 8), [5]);
        act(&mut mouse, &mut cpu, &mut mem, [4, 0, 639, 199]);
        assert_eq!(dots_at(&mem, picture, 0, 0), [5; 8]);
        assert_eq!(dots_at(&mem, picture, 310, 199), [5, 10, 10]);
        assert_eq!(dots_at(&mem, picture, 319, 190), [5]);
        assert_eq!(dots_at(&mem, picture, 319, 191), [10]);
    }

    #[test]
    fn dots_a_program_drew_over_the_arrow_are_left_alone() {
        let (mut mouse, mut cpu, mut mem, picture) = page_of_dots(0x13);
        act(&mut mouse, &mut cpu, &mut mem, [1, 0, 0, 0]);
        picture.write(&mut mem, 161, 103, 9);
        act(&mut mouse, &mut cpu, &mut mem, [2, 0, 0, 0]);
        assert_eq!(dots_at(&mem, picture, 159, 103), [5, 5, 9, 5, 5, 5]);
    }

    #[test]
    fn the_entry_point_is_a_do_nothing_and_a_return() {
        let mut mem = Memory::new();
        crate::bios::install(&mut mem);
        Mouse::install(&mut mem);

        assert_eq!(mem.read_u8(0xFD070), 0x90);
        assert_eq!(mem.read_u8(0xFD071), 0xCF);
    }

    #[test]
    fn a_reset_says_there_is_a_mouse_with_two_buttons() {
        let (mut mouse, mut cpu, mem) = text();
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [0, 0x1234, 5, 6]),
            [0xFFFF, 2, 5, 6]
        );
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [0x21, 0x1234, 5, 6]),
            [0xFFFF, 2, 5, 6]
        );
    }

    #[test]
    fn a_reset_puts_the_mouse_in_the_middle_of_the_screen() {
        let (mut mouse, mut cpu, mem) = text();
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 96, 0));

        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 240, 0));

        let (mut mouse, mut cpu, mem) = set_up(0x10, 80);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 175, 0));
    }

    #[test]
    fn eight_mickeys_are_eight_dots_across_and_sixteen_are_eight_down() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        mouse.motion(&mem, 10, 32);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (330, 256, 0));

        mouse.motion(&mem, -20, -4);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (310, 254, 0));
    }

    #[test]
    fn movement_too_small_for_a_dot_is_kept_for_later() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        // One mickey down is half a dot.
        mouse.motion(&mem, 0, 1);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 240, 0));
        mouse.motion(&mem, 0, 1);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 241, 0));
    }

    #[test]
    fn the_mouse_stops_at_the_edges_of_the_screen() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        mouse.motion(&mem, 5000, 5000);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (639, 479, 0));
        mouse.motion(&mem, -5000, -5000);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (0, 0, 0));
        // It does not have to be brought back from beyond the edge.
        mouse.motion(&mem, 3, 0);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (3, 0, 0));
    }

    #[test]
    fn in_text_the_place_is_the_corner_of_a_character() {
        let (mut mouse, mut cpu, mem) = text();
        mouse.motion(&mem, 5, 6);
        // 325 across and 99 down, in the character at 320 and 96.
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 96, 0));
        mouse.motion(&mem, 3, 10);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (328, 104, 0));

        let (mut mouse, mut cpu, mem) = set_up(0x01, 40);
        mouse.motion(&mem, 15, 0);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 96, 0));
        mouse.motion(&mem, 1, 0);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (336, 96, 0));
    }

    #[test]
    fn in_320_dot_graphics_the_place_is_an_even_number_across() {
        let (mut mouse, mut cpu, mem) = set_up(0x13, 40);
        mouse.motion(&mem, 1, 2);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 101, 0));
        mouse.motion(&mem, 1, 0);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (322, 101, 0));
    }

    #[test]
    fn a_program_can_put_the_mouse_somewhere() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        call(&mut mouse, &mut cpu, &mem, [4, 0, 100, 50]);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (100, 50, 0));

        // Somewhere off the screen is the nearest place on it.
        call(&mut mouse, &mut cpu, &mem, [4, 0, 2000, 0xFFFF]);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (639, 0, 0));
    }

    #[test]
    fn a_program_can_set_the_limits() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        call(&mut mouse, &mut cpu, &mem, [7, 0, 100, 200]);
        // Given the wrong way around, they still work.
        call(&mut mouse, &mut cpu, &mem, [8, 0, 60, 50]);
        // The mouse was outside them and is brought in.
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (200, 60, 0));

        mouse.motion(&mem, -500, -500);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (100, 50, 0));
    }

    #[test]
    fn the_buttons_are_two_bits() {
        let (mut mouse, mut cpu, mem) = text();
        mouse.button(&mem, MouseButton::Right, true);
        assert_eq!(place(&mut mouse, &mut cpu, &mem).2, 0b10);
        mouse.button(&mem, MouseButton::Left, true);
        assert_eq!(place(&mut mouse, &mut cpu, &mem).2, 0b11);
        mouse.button(&mem, MouseButton::Right, false);
        assert_eq!(place(&mut mouse, &mut cpu, &mem).2, 0b01);
    }

    #[test]
    fn presses_are_counted_until_a_program_asks() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        mouse.button(&mem, MouseButton::Left, true);
        mouse.button(&mem, MouseButton::Left, false);
        mouse.motion(&mem, 10, 0);
        mouse.button(&mem, MouseButton::Left, true);

        // Two presses, the last at 330, and the button is down now.
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [5, 0, 0, 0]),
            [0b01, 2, 330, 240]
        );
        // Asking empties the count.
        assert_eq!(call(&mut mouse, &mut cpu, &mem, [5, 0, 0, 0])[1], 0);
        // The other button was never pressed.
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [5, 1, 7, 7]),
            [0b01, 0, 0, 0]
        );
    }

    #[test]
    fn releases_are_counted_apart_from_presses() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        mouse.button(&mem, MouseButton::Right, true);
        mouse.motion(&mem, 0, 20);
        mouse.button(&mem, MouseButton::Right, false);

        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [6, 1, 0, 0]),
            [0, 1, 320, 250]
        );
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [5, 1, 0, 0]),
            [0, 1, 320, 240]
        );
    }

    #[test]
    fn a_button_that_is_already_down_is_not_pressed_again() {
        let (mut mouse, mut cpu, mem) = text();
        mouse.button(&mem, MouseButton::Left, true);
        mouse.button(&mem, MouseButton::Left, true);
        mouse.button(&mem, MouseButton::Right, false);

        assert_eq!(call(&mut mouse, &mut cpu, &mem, [5, 0, 0, 0])[1], 1);
        assert_eq!(call(&mut mouse, &mut cpu, &mem, [6, 1, 0, 0])[1], 0);
    }

    #[test]
    fn a_button_number_the_mouse_does_not_have_was_never_pressed() {
        let (mut mouse, mut cpu, mem) = text();
        mouse.button(&mem, MouseButton::Left, true);
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [5, 2, 9, 9]),
            [0b01, 0, 0, 0]
        );
    }

    #[test]
    fn the_motion_counters_are_mickeys_and_empty_when_read() {
        let (mut mouse, mut cpu, mem) = text();
        mouse.motion(&mem, 30, -7);
        mouse.motion(&mem, 5, -1);
        let [_, _, across, down] = call(&mut mouse, &mut cpu, &mem, [0x0B, 0, 0, 0]);
        assert_eq!((across as i16, down as i16), (35, -8));
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [0x0B, 0, 9, 9]),
            [0x0B, 0, 0, 0]
        );
    }

    #[test]
    fn the_motion_counters_count_past_the_edge_of_the_screen() {
        let (mut mouse, mut cpu, mem) = text();
        mouse.motion(&mem, 2000, 0);
        let [_, _, across, _] = call(&mut mouse, &mut cpu, &mem, [0x0B, 0, 0, 0]);
        assert_eq!(across, 2000);
    }

    #[test]
    fn a_program_can_make_the_mouse_slower_or_faster() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        // Sixteen mickeys to eight dots across, and four down.
        call(&mut mouse, &mut cpu, &mem, [0x0F, 0, 16, 4]);
        mouse.motion(&mem, 16, 4);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (328, 248, 0));

        // A ratio of nothing is ignored.
        call(&mut mouse, &mut cpu, &mem, [0x0F, 0, 0, 4]);
        mouse.motion(&mem, 16, 0);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (336, 248, 0));
    }

    #[test]
    fn showing_and_hiding_are_counted() {
        let (mut mouse, mut cpu, mem) = text();
        assert_eq!(mouse.hidden, -1, "hidden after a reset");
        call(&mut mouse, &mut cpu, &mem, [1, 0, 0, 0]);
        assert_eq!(mouse.hidden, 0);
        // Shown is as shown as it gets.
        call(&mut mouse, &mut cpu, &mem, [1, 0, 0, 0]);
        assert_eq!(mouse.hidden, 0);
        // Hidden twice has to be shown twice.
        call(&mut mouse, &mut cpu, &mem, [2, 0, 0, 0]);
        call(&mut mouse, &mut cpu, &mem, [2, 0, 0, 0]);
        call(&mut mouse, &mut cpu, &mem, [1, 0, 0, 0]);
        assert_eq!(mouse.hidden, -1);
    }

    #[test]
    fn the_cursor_shapes_are_kept() {
        let (mut mouse, mut cpu, mut mem) = text();
        call(&mut mouse, &mut cpu, &mem, [0x0A, 0, 0x00FF, 0x1F00]);
        assert!(!mouse.hardware_text_cursor);
        assert_eq!(mouse.text_cursor, (0x00FF, 0x1F00));
        call(&mut mouse, &mut cpu, &mem, [0x0A, 1, 6, 7]);
        assert!(mouse.hardware_text_cursor);

        for row in 0..32u16 {
            mem.write_u16(0x20000 + u32::from(row) * 2, 0x1000 + row);
        }
        cpu.regs.set_seg(SegReg::ES, 0x2000);
        call(&mut mouse, &mut cpu, &mem, [0x09, 3, 0xFFFE, 0x0000]);
        assert_eq!(mouse.graphics_cursor.hot_spot, (3, -2));
        assert_eq!(mouse.graphics_cursor.masks[0], 0x1000);
        assert_eq!(mouse.graphics_cursor.masks[31], 0x101F);
    }

    #[test]
    fn a_reset_undoes_what_a_program_set_and_keeps_a_held_button() {
        let (mut mouse, mut cpu, mem) = set_up(0x12, 80);
        call(&mut mouse, &mut cpu, &mem, [1, 0, 0, 0]);
        call(&mut mouse, &mut cpu, &mem, [7, 0, 10, 20]);
        call(&mut mouse, &mut cpu, &mem, [0x0F, 0, 1, 1]);
        call(&mut mouse, &mut cpu, &mem, [0x0A, 0, 1, 2]);
        mouse.motion(&mem, 3, 3);
        mouse.button(&mem, MouseButton::Left, true);

        call(&mut mouse, &mut cpu, &mem, [0, 0, 0, 0]);

        let mut fresh = Mouse::new();
        fresh.mode = 0x12;
        fresh.fit_screen();
        fresh.buttons = 0b01;
        assert_eq!(mouse, fresh);
    }

    #[test]
    fn a_new_video_mode_is_a_new_screen() {
        let (mut mouse, mut cpu, mut mem) = text();
        call(&mut mouse, &mut cpu, &mem, [1, 0, 0, 0]);
        call(&mut mouse, &mut cpu, &mem, [7, 0, 0, 100]);
        call(&mut mouse, &mut cpu, &mem, [0x0F, 0, 16, 16]);

        mem.write_u8(VIDEO_MODE, 0x12);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (320, 240, 0));
        assert_eq!(mouse.hidden, -1);
        mouse.motion(&mem, 5000, 5000);
        assert_eq!(place(&mut mouse, &mut cpu, &mem), (639, 479, 0));
        // The ratio is the program's and stays.
        assert_eq!(mouse.ratio, (16, 16));
    }

    #[test]
    fn the_driver_says_what_it_is() {
        let (mut mouse, mut cpu, mem) = text();
        assert_eq!(
            call(&mut mouse, &mut cpu, &mem, [0x24, 0, 0, 7]),
            [0x24, 0x0700, 0x0204, 7]
        );
    }

    #[test]
    fn a_function_the_driver_does_not_have_changes_nothing() {
        let (mut mouse, mut cpu, mem) = text();
        let before = mouse.clone();
        for function in [0x0D, 0x10, 0x13, 0x15, 0x1A, 0x25, 0x4D, 0xFFFF] {
            assert_eq!(
                call(&mut mouse, &mut cpu, &mem, [function, 1, 2, 3]),
                [function, 1, 2, 3]
            );
        }
        assert_eq!(mouse, before);
    }
}
