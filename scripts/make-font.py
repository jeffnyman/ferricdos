#!/usr/bin/env python3
"""Writes core/src/vga/font.rs, the fonts the video adapter and BIOS draw
text with.

The glyphs come from Unscii, a bitmap font by Viznut that is in the public
domain: https://github.com/viznut/unscii (fontfiles/unscii-16.hex and
fontfiles/unscii-8.hex). Only the plain 8x16 and 8x8 fonts are used. The
"full" variant borrows glyphs from GNU Unifont and is under the GPL, so it
must not be used here.

A PC's character set, code page 437, has 256 characters. Unscii is a Unicode
font, so each of the 256 is looked up by the Unicode character it stands for.
Four of them are not in Unscii and are drawn below, once at each size.

Usage: scripts/make-font.py path/to/unscii-16.hex path/to/unscii-8.hex
"""

import os
import sys

# What the first 32 characters look like on a PC's screen. As bytes sent to a
# terminal they are control codes, but in video memory they are pictures.
LOW = [
    0x0020, 0x263A, 0x263B, 0x2665, 0x2666, 0x2663, 0x2660, 0x2022,
    0x25D8, 0x25CB, 0x25D9, 0x2642, 0x2640, 0x266A, 0x266B, 0x263C,
    0x25BA, 0x25C4, 0x2195, 0x203C, 0x00B6, 0x00A7, 0x25AC, 0x21A8,
    0x2191, 0x2193, 0x2192, 0x2190, 0x221F, 0x2194, 0x25B2, 0x25BC,
]

# The four characters Unscii does not have, drawn for this project: first
# sixteen lines tall, then eight.
DRAWN = {
    # The sun.
    0x0F: """
        ........
        ........
        ...##...
        ...##...
        ##.##.##
        .######.
        ###..###
        .######.
        ##.##.##
        ...##...
        ...##...
        ........
        ........
        ........
        ........
        ........
    """,
    # The house.
    0x7F: """
        ........
        ........
        ........
        ........
        ...#....
        ..###...
        .##.##..
        ##...##.
        ##...##.
        ##...##.
        ##...##.
        #######.
        ........
        ........
        ........
        ........
    """,
    # The dot that is a little larger than the one at FAh.
    0xF9: """
        ........
        ........
        ........
        ........
        ........
        ........
        ........
        ...##...
        ...##...
        ........
        ........
        ........
        ........
        ........
        ........
        ........
    """,
}

DRAWN_SMALL = {
    # The sun.
    0x0F: """
        ...##...
        ##.##.##
        ..####..
        ###..###
        ###..###
        ..####..
        ##.##.##
        ...##...
    """,
    # The house.
    0x7F: """
        ........
        ...#....
        ..###...
        .##.##..
        ##...##.
        ##...##.
        #######.
        ........
    """,
    # The dot that is a little larger than the one at FAh.
    0xF9: """
        ........
        ........
        ........
        ...##...
        ...##...
        ........
        ........
        ........
    """,
}

# The reversed not sign is the not sign at AAh, turned around.
MIRRORED = {0xA9: 0xAA}


def unicode_of(code):
    """The Unicode character that a code page 437 character stands for."""
    if code < 0x20:
        return LOW[code]
    if code == 0x7F:
        return 0x2302
    return ord(bytes([code]).decode("cp437"))


def rows_of_drawing(drawing, height):
    rows = [line.strip() for line in drawing.strip().splitlines()]
    assert len(rows) == height and all(len(row) == 8 for row in rows)
    return [int(row.replace(".", "0").replace("#", "1"), 2) for row in rows]


def mirror(row):
    return int(format(row, "08b")[::-1], 2)


def glyphs_from(path, height, drawn):
    """The 256 characters at one size, from one of Unscii's files."""
    unscii = {}
    with open(path, encoding="ascii") as source:
        for line in source:
            point, bitmap = line.strip().split(":")
            if len(bitmap) == height * 2:
                unscii[int(point, 16)] = list(bytes.fromhex(bitmap))

    glyphs = []
    for code in range(256):
        if code in drawn:
            glyphs.append(rows_of_drawing(drawn[code], height))
        elif code in MIRRORED:
            glyphs.append([mirror(row) for row in unscii[unicode_of(MIRRORED[code])]])
        else:
            glyphs.append(unscii[unicode_of(code)])
    return glyphs


def write_table(out, glyphs):
    for code, rows in enumerate(glyphs):
        body = ", ".join(f"0x{row:02X}" for row in rows)
        out.write(f"    [{body}], // {code:02X}h\n")
    out.write("];\n")


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)

    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    with open(os.path.join(root, "core/src/vga/font.rs"), "w", encoding="ascii") as out:
        out.write(HEADER)
        write_table(out, glyphs_from(sys.argv[1], 16, DRAWN))
        out.write(SMALL_HEADER)
        write_table(out, glyphs_from(sys.argv[2], 8, DRAWN_SMALL))
        out.write(FOOTER)


HEADER = """\
//! The fonts the video adapter and the BIOS draw text with.
//!
//! A VGA keeps the shapes of its characters in its own memory, loaded
//! there by the BIOS from a font in ROM. In a graphics mode the BIOS
//! draws the characters itself, dot by dot, from the same ROM. IBM's
//! fonts are IBM's, so these are different ones with the same job: 256
//! characters, the PC's code page 437, each eight dots wide. There are
//! three heights, for screens of 400 or 480 lines, of 350, and of 200:
//! sixteen lines, fourteen, and eight.
//!
//! The glyphs come from Unscii, a bitmap font by Viznut that is in the
//! public domain (<https://github.com/viznut/unscii>, the plain fonts
//! in `fontfiles/unscii-16.hex` and `fontfiles/unscii-8.hex`). Four
//! characters that Unscii does not have were drawn for this project at
//! both sizes: the sun at `0Fh`, the house at `7Fh`, the reversed not
//! sign at `A9h` and the dot at `F9h`.
//!
//! Unscii has no font fourteen lines tall. That one is made from the
//! sixteen-line font by [`squeezed`], which takes two lines out of
//! each character.
//!
//! This file is written by `scripts/make-font.py`. Change the script,
//! not this file.

/// How many lines tall a character is in the largest font.
pub(crate) const GLYPH_HEIGHT: usize = 16;

/// How many lines tall a character is in the other two.
pub(crate) const MEDIUM_GLYPH_HEIGHT: usize = 14;
pub(crate) const SMALL_GLYPH_HEIGHT: usize = 8;

/// The shape of each character: one byte for each line from the top
/// down, with the leftmost dot in the top bit.
#[rustfmt::skip]
pub(crate) const GLYPHS: [[u8; GLYPH_HEIGHT]; 256] = [
"""

SMALL_HEADER = """
/// The same characters eight lines tall, for the graphics modes with
/// 200 lines.
#[rustfmt::skip]
pub(crate) const SMALL_GLYPHS: [[u8; SMALL_GLYPH_HEIGHT]; 256] = [
"""

FOOTER = """
/// A character of the sixteen-line font with two lines taken out, to
/// make it fourteen lines tall.
///
/// One line goes from the top half and one from the bottom, and each
/// is the line that will be missed least. If the outermost line is
/// blank, that is the one. If not, it is the line nearest the edge
/// that repeats the line next to it, so a stem or a box-drawing line
/// gets a little shorter and keeps its shape. A character with no
/// such line loses its outermost one.
pub(crate) fn squeezed(glyph: &[u8; GLYPH_HEIGHT]) -> [u8; MEDIUM_GLYPH_HEIGHT] {
    let last = GLYPH_HEIGHT - 1;
    let top = if glyph[0] == 0 {
        0
    } else {
        (0..GLYPH_HEIGHT / 2 - 1)
            .find(|&line| glyph[line] == glyph[line + 1])
            .unwrap_or(0)
    };
    let bottom = if glyph[last] == 0 {
        last
    } else {
        (GLYPH_HEIGHT / 2 + 1..=last)
            .rev()
            .find(|&line| glyph[line] == glyph[line - 1])
            .unwrap_or(last)
    };

    let mut kept = glyph
        .iter()
        .enumerate()
        .filter(|&(line, _)| line != top && line != bottom)
        .map(|(_, &row)| row);
    std::array::from_fn(|_| kept.next().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_loses_the_blank_lines_above_and_below_it() {
        let squeezed = squeezed(&GLYPHS[usize::from(b'A')]);

        assert_eq!(squeezed[..], GLYPHS[usize::from(b'A')][1..15]);
    }

    #[test]
    fn the_underline_is_kept_at_the_bottom() {
        // All of it is on the last line, so a blank line above goes.
        let squeezed = squeezed(&GLYPHS[usize::from(b'_')]);

        assert_eq!(squeezed[13], 0xFF);
        assert!(squeezed[..13].iter().all(|&row| row == 0));
    }

    #[test]
    fn a_line_from_top_to_bottom_still_reaches_both() {
        // The vertical line of the box-drawing characters.
        let squeezed = squeezed(&GLYPHS[0xB3]);

        assert!(squeezed.iter().all(|&row| row == GLYPHS[0xB3][0]));
    }

    #[test]
    fn the_two_half_blocks_stay_halves() {
        assert_eq!(squeezed(&GLYPHS[0xDF])[..7], [0xFF; 7]);
        assert_eq!(squeezed(&GLYPHS[0xDF])[7..], [0x00; 7]);
        assert_eq!(squeezed(&GLYPHS[0xDC])[..7], [0x00; 7]);
        assert_eq!(squeezed(&GLYPHS[0xDC])[7..], [0xFF; 7]);
    }

    #[test]
    fn the_small_font_has_the_letters_in_it() {
        assert_eq!(
            SMALL_GLYPHS[usize::from(b'A')],
            [0x18, 0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x00]
        );
        assert_eq!(SMALL_GLYPHS[usize::from(b' ')], [0; 8]);
        assert_eq!(SMALL_GLYPHS[0xDB], [0xFF; 8]);
    }
}
"""

if __name__ == "__main__":
    main()
