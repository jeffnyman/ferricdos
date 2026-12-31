//! Function 29h: reading a file name into a file control block.
//!
//! A file control block is how DOS 1 named a file: a drive number,
//! eight characters of name and three of extension, each filled out
//! with spaces, with no directories anywhere. Function 29h takes a
//! name as a person types it, `b:report.txt`, and lays it out that
//! way. It turns `*` into as many `?` as fill the rest of the field,
//! which is also why programs that never open a file through a
//! control block still call it: it is the easy way to get a name or
//! a pattern into a fixed shape that can be compared a character at a
//! time. CompuShow lists no files without it.
//!
//! The functions that open, read and write files through a control
//! block (`0Fh` to `28h`) are still not here.
//!
//! Ralf Brown's Interrupt List gives the registers. It is brief about
//! the details, so those follow what the routine in Microsoft's
//! MS-DOS 2.0 and 4.0 sources does: which characters end a name, that
//! blanks are always skipped, that the four bytes after the
//! extension are zeroed, and that a bad drive letter is reported
//! without stopping the rest from being read.

use super::paths;
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::host::Host;
use crate::memory::{Memory, physical_address};

/// The bits of `AL` on the way in.
const SKIP_SEPARATOR: u8 = 0x01;
const KEEP_DRIVE: u8 = 0x02;
const KEEP_NAME: u8 = 0x04;
const KEEP_EXTENSION: u8 = 0x08;

/// What `AL` says on the way out.
const PLAIN: u8 = 0x00;
const WILDCARDS: u8 = 0x01;
const BAD_DRIVE: u8 = 0xFF;

/// Where the parts are in a file control block, and how long.
const NAME: u16 = 1;
const NAME_LENGTH: u16 = 8;
const EXTENSION: u16 = 9;
const EXTENSION_LENGTH: u16 = 3;
const AFTER_EXTENSION: u16 = 12;

/// The characters that can stand between two names on a command
/// line. One of them at the start is skipped if the program asks.
const SEPARATORS: &[u8] = b":<|>+=;,";

/// Whether a character ends a name.
fn ends_a_name(character: u8) -> bool {
    character <= b' ' || SEPARATORS.contains(&character) || b".\"/\\[]".contains(&character)
}

/// Function 29h. The name is at `DS:SI` and the file control block at
/// `ES:DI`. `SI` comes back pointing at the first character that was
/// not part of the name, and `AL` says whether the name had wildcards
/// or a drive that does not exist.
pub(super) fn parse(cpu: &mut Cpu, mem: &mut Memory, host: &mut Host) {
    let options = cpu.regs.get8(Reg8::AL);
    let text = cpu.regs.seg(SegReg::DS);
    let mut at = cpu.regs.get16(Reg16::SI);
    let block = (cpu.regs.seg(SegReg::ES), cpu.regs.get16(Reg16::DI));
    let read = |mem: &Memory, at: u16| mem.read_u8(physical_address(text, at));
    let place = |offset: u16| physical_address(block.0, block.1.wrapping_add(offset));
    let skip_blanks = |mem: &Memory, at: &mut u16| {
        while matches!(read(mem, *at), b' ' | b'\t') {
            *at = at.wrapping_add(1);
        }
    };

    skip_blanks(mem, &mut at);
    if options & SKIP_SEPARATOR != 0 && SEPARATORS.contains(&read(mem, at)) {
        at = at.wrapping_add(1);
        skip_blanks(mem, &mut at);
    }

    // A letter and a colon are a drive. One that does not exist is
    // noted, and the name after it is read all the same.
    let mut bad_drive = false;
    if read(mem, at.wrapping_add(1)) == b':' {
        let number = read(mem, at).to_ascii_uppercase().wrapping_sub(b'@');
        bad_drive = !(1..=26).contains(&number) || host.drive(paths::letter(number - 1)).is_none();
        mem.write_u8(place(0), number);
        at = at.wrapping_add(2);
    } else if options & KEEP_DRIVE == 0 {
        mem.write_u8(place(0), 0);
    }

    let mut wildcards = false;
    let mut field = |mem: &mut Memory, at: &mut u16, start: u16, length: u16, keep: bool| {
        if ends_a_name(read(mem, *at)) {
            if !keep {
                for offset in 0..length {
                    mem.write_u8(place(start + offset), b' ');
                }
            }
            return;
        }
        let mut filled = 0;
        let mut starred = false;
        // A name cannot be longer than its segment, which keeps
        // memory with no ending character in it from going around
        // forever.
        for _ in 0..=u16::MAX {
            let character = read(mem, *at);
            if ends_a_name(character) {
                break;
            }
            *at = at.wrapping_add(1);
            match character {
                _ if starred || filled == length => {}
                b'*' => {
                    starred = true;
                    wildcards = true;
                    while filled < length {
                        mem.write_u8(place(start + filled), b'?');
                        filled += 1;
                    }
                }
                _ => {
                    wildcards |= character == b'?';
                    mem.write_u8(place(start + filled), character.to_ascii_uppercase());
                    filled += 1;
                }
            }
        }
        while filled < length {
            mem.write_u8(place(start + filled), b' ');
            filled += 1;
        }
    };

    field(mem, &mut at, NAME, NAME_LENGTH, options & KEEP_NAME != 0);
    let keep_extension = options & KEEP_EXTENSION != 0;
    if read(mem, at) == b'.' {
        at = at.wrapping_add(1);
        field(mem, &mut at, EXTENSION, EXTENSION_LENGTH, keep_extension);
    } else if !keep_extension {
        for offset in 0..EXTENSION_LENGTH {
            mem.write_u8(place(EXTENSION + offset), b' ');
        }
    }
    for offset in 0..4 {
        mem.write_u8(place(AFTER_EXTENSION + offset), 0);
    }

    cpu.regs.set16(Reg16::SI, at);
    cpu.regs.set8(
        Reg8::AL,
        match (bad_drive, wildcards) {
            (true, _) => BAD_DRIVE,
            (false, true) => WILDCARDS,
            (false, false) => PLAIN,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::super::testing::{Machine, SCRATCH};
    use super::*;

    /// Where the tests put the file control block.
    const BLOCK: u16 = 0x0300;

    /// Parses `text` with `options` into a block that starts out as
    /// sixteen bytes of `#`, and returns `AL`, how many characters
    /// were used, and the block.
    fn parsed(text: &[u8], options: u8) -> (u8, u16, Vec<u8>) {
        let mut machine = Machine::new();
        let psp = machine.psp;
        let at = |offset: u16| physical_address(psp, offset);
        for (place, &byte) in text.iter().chain(&[0]).enumerate() {
            machine.mem.write_u8(at(SCRATCH + place as u16), byte);
        }
        for place in 0..16 {
            machine.mem.write_u8(at(BLOCK + place), b'#');
        }
        machine.cpu.regs.set16(Reg16::SI, SCRATCH);
        machine.cpu.regs.set16(Reg16::DI, BLOCK);
        machine.function(0x2900 | u16::from(options));

        assert_eq!(machine.cpu.regs.get16(Reg16::DI), BLOCK);
        let used = machine.cpu.regs.get16(Reg16::SI) - SCRATCH;
        let block = (0..16).map(|place| machine.mem.read_u8(at(BLOCK + place)));
        (machine.al(), used, block.collect())
    }

    /// A block with a drive number, a name and an extension as they
    /// should come out, and the four zeros after them.
    fn block(drive: u8, name: &[u8; 8], extension: &[u8; 3]) -> Vec<u8> {
        let mut block = vec![drive];
        block.extend(name);
        block.extend(extension);
        block.extend([0; 4]);
        block
    }

    #[test]
    fn a_name_is_laid_out_in_capitals_and_filled_with_spaces() {
        let (al, used, got) = parsed(b"report.tx", 0);
        assert_eq!(al, 0x00);
        assert_eq!(used, 9);
        assert_eq!(got, block(0, b"REPORT  ", b"TX "));
    }

    #[test]
    fn a_drive_letter_becomes_a_number_counted_from_one() {
        let (al, used, got) = parsed(b"c:a.b", 0);
        assert_eq!(al, 0x00);
        assert_eq!(used, 5);
        assert_eq!(got, block(3, b"A       ", b"B  "));
    }

    #[test]
    fn a_drive_that_is_not_there_is_reported_and_the_name_still_read() {
        let (al, used, got) = parsed(b"q:a.b", 0);
        assert_eq!(al, 0xFF);
        assert_eq!(used, 5);
        assert_eq!(got, block(17, b"A       ", b"B  "));

        let (al, _, got) = parsed(b"1:*.b", 0);
        assert_eq!(al, 0xFF, "a bad drive outranks a wildcard");
        assert_eq!(got[0], b'1'.wrapping_sub(b'@'));
    }

    #[test]
    fn a_star_fills_what_is_left_of_its_field_with_question_marks() {
        let (al, used, got) = parsed(b"ab*xyz.g*", 0);
        assert_eq!(al, 0x01);
        assert_eq!(used, 9);
        assert_eq!(got, block(0, b"AB??????", b"G??"));

        let (al, _, got) = parsed(b"*.*", 0);
        assert_eq!(al, 0x01);
        assert_eq!(got, block(0, b"????????", b"???"));
    }

    #[test]
    fn a_question_mark_is_a_wildcard_and_stays_as_it_is() {
        let (al, _, got) = parsed(b"a?c.gif", 0);
        assert_eq!(al, 0x01);
        assert_eq!(got, block(0, b"A?C     ", b"GIF"));
    }

    #[test]
    fn what_does_not_fit_is_read_past_and_dropped() {
        let (al, used, got) = parsed(b"longfilename.text more", 0);
        assert_eq!(al, 0x00);
        assert_eq!(used, 17);
        assert_eq!(got, block(0, b"LONGFILE", b"TEX"));
    }

    #[test]
    fn the_name_ends_at_a_character_no_name_can_hold() {
        for (text, used) in [
            (&b"a.b c"[..], 3),
            (b"a.b\tc", 3),
            (b"a.b,c", 3),
            (b"a.b/c", 3),
            (b"a.b\\c", 3),
            (b"a.b=c", 3),
            (b"a.b.c", 3),
            (b"a.b\rc", 3),
            (b"a.b", 3),
        ] {
            let (al, got_used, got) = parsed(text, 0);
            assert_eq!(al, 0x00);
            assert_eq!(got_used, used, "{text:?}");
            assert_eq!(got, block(0, b"A       ", b"B  "));
        }
    }

    #[test]
    fn blanks_before_the_name_are_always_skipped() {
        let (_, used, got) = parsed(b" \t a.b", 0);
        assert_eq!(used, 6);
        assert_eq!(got, block(0, b"A       ", b"B  "));
    }

    #[test]
    fn one_separator_before_the_name_is_skipped_only_when_asked() {
        let (_, used, got) = parsed(b" ; a.b", 0);
        assert_eq!(used, 1, "the name is empty and ends at the semicolon");
        assert_eq!(got, block(0, b"        ", b"   "));

        let (_, used, got) = parsed(b" ; a.b", 1);
        assert_eq!(used, 6);
        assert_eq!(got, block(0, b"A       ", b"B  "));
    }

    #[test]
    fn a_period_alone_is_used_up_and_leaves_both_fields_blank() {
        let (al, used, got) = parsed(b". next", 0);
        assert_eq!(al, 0x00);
        assert_eq!(used, 1);
        assert_eq!(got, block(0, b"        ", b"   "));

        let (_, used, got) = parsed(b".txt", 0);
        assert_eq!(used, 4);
        assert_eq!(got, block(0, b"        ", b"TXT"));
    }

    #[test]
    fn what_the_name_leaves_out_can_be_kept_from_the_block() {
        // Nothing given at all, and everything kept.
        let (al, used, got) = parsed(b"", 0x0E);
        assert_eq!(al, 0x00);
        assert_eq!(used, 0);
        assert_eq!(got[..12], *b"############");
        assert_eq!(got[12..], [0; 4]);

        // A name with no extension: the extension is kept.
        let (_, _, got) = parsed(b"a:new", 0x0E);
        assert_eq!(got[0], 1);
        assert_eq!(got[1..9], *b"NEW     ");
        assert_eq!(got[9..12], *b"###");

        // An extension that is given replaces the one there.
        let (_, _, got) = parsed(b"new.x", 0x0E);
        assert_eq!(got[0], b'#');
        assert_eq!(got[9..12], *b"X  ");
    }

    #[test]
    fn the_registers_other_than_al_and_si_are_left_alone() {
        let mut machine = Machine::new();
        machine
            .mem
            .write_u8(physical_address(machine.psp, SCRATCH), 0);
        machine.cpu.regs.set16(Reg16::SI, SCRATCH);
        machine.cpu.regs.set16(Reg16::DI, BLOCK);
        machine.cpu.regs.set16(Reg16::BX, 0x1234);
        machine.function(0x2900);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), 0x1234);
        assert_eq!(machine.cpu.regs.get8(Reg8::AH), 0x29);
    }
}
