#!/usr/bin/env python3
"""Writes core/src/vga/font.rs, the font the video adapter draws text with.

The glyphs come from Unscii, a bitmap font by Viznut that is in the public
domain: https://github.com/viznut/unscii (fontfiles/unscii-16.hex). Only the
plain 8x16 font is used. The "full" variant borrows glyphs from GNU Unifont
and is under the GPL, so it must not be used here.

A PC's character set, code page 437, has 256 characters. Unscii is a Unicode
font, so each of the 256 is looked up by the Unicode character it stands for.
Four of them are not in Unscii and are drawn below.

Usage: scripts/make-font.py path/to/unscii-16.hex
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

# The four characters Unscii does not have, drawn for this project.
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

# The reversed not sign is the not sign at AAh, turned around.
MIRRORED = {0xA9: 0xAA}


def unicode_of(code):
    """The Unicode character that a code page 437 character stands for."""
    if code < 0x20:
        return LOW[code]
    if code == 0x7F:
        return 0x2302
    return ord(bytes([code]).decode("cp437"))


def rows_of_drawing(drawing):
    rows = [line.strip() for line in drawing.strip().splitlines()]
    assert len(rows) == 16 and all(len(row) == 8 for row in rows)
    return [int(row.replace(".", "0").replace("#", "1"), 2) for row in rows]


def mirror(row):
    return int(format(row, "08b")[::-1], 2)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)

    unscii = {}
    with open(sys.argv[1], encoding="ascii") as source:
        for line in source:
            point, bitmap = line.strip().split(":")
            if len(bitmap) == 32:
                unscii[int(point, 16)] = list(bytes.fromhex(bitmap))

    glyphs = []
    for code in range(256):
        if code in DRAWN:
            glyphs.append(rows_of_drawing(DRAWN[code]))
        elif code in MIRRORED:
            glyphs.append([mirror(row) for row in unscii[unicode_of(MIRRORED[code])]])
        else:
            glyphs.append(unscii[unicode_of(code)])

    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    with open(os.path.join(root, "core/src/vga/font.rs"), "w", encoding="ascii") as out:
        out.write(HEADER)
        for code, rows in enumerate(glyphs):
            body = ", ".join(f"0x{row:02X}" for row in rows)
            out.write(f"    [{body}], // {code:02X}h\n")
        out.write("];\n")


HEADER = """\
//! The font the video adapter draws text with.
//!
//! A VGA keeps the shapes of its characters in its own memory, loaded
//! there by the BIOS from a font in ROM. IBM's font is IBM's, so this
//! is a different one with the same job: 256 characters, the PC's code
//! page 437, each eight dots wide and sixteen lines tall.
//!
//! The glyphs come from Unscii, a bitmap font by Viznut that is in the
//! public domain (<https://github.com/viznut/unscii>, the plain 8x16
//! font in `fontfiles/unscii-16.hex`). Four characters that Unscii does
//! not have were drawn for this project: the sun at `0Fh`, the house at
//! `7Fh`, the reversed not sign at `A9h` and the dot at `F9h`.
//!
//! This file is written by `scripts/make-font.py`. Change the script,
//! not this file.

/// How many lines tall a character is.
pub(crate) const GLYPH_HEIGHT: usize = 16;

/// The shape of each character: one byte for each line from the top
/// down, with the leftmost dot in the top bit.
#[rustfmt::skip]
pub(crate) const GLYPHS: [[u8; GLYPH_HEIGHT]; 256] = [
"""

if __name__ == "__main__":
    main()
