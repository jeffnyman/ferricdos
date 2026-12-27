//! Small DOS programs, run from start to finish.
//!
//! Each program here is a few instructions, assembled by hand, with the
//! assembly beside the bytes. DOS loads it from a drive in memory and
//! runs it on a whole machine: processor, BIOS, timer, video. The test
//! then looks at what a person would see, which is the program's
//! return code and the screen.

use ferricdos::host::DosError;
use ferricdos_harness::guest::{F1, Guest};

/// Runs one program with no arguments and returns the machine it ran
/// on and its return code.
fn run(image: &[u8]) -> (Guest, Option<u8>) {
    let mut guest = Guest::new(&[("TEST.COM", image)]);
    let code = guest.run("C:\\TEST.COM", "").unwrap();
    (guest, code)
}

#[test]
fn a_program_ends_with_the_return_code_it_gives() {
    let (_, code) = run(&[
        0xB8, 0x2A, 0x4C, // MOV AX, 4C2Ah
        0xCD, 0x21, // INT 21h
    ]);
    assert_eq!(code, Some(0x2A));
}

#[test]
fn a_program_that_returns_ends_with_a_code_of_zero() {
    // A .COM program starts with a zero on its stack, so a plain
    // return goes to the INT 20h at the start of its PSP.
    let (_, code) = run(&[0xC3]); // RET
    assert_eq!(code, Some(0));
}

#[test]
fn a_program_can_end_through_interrupt_20h() {
    let (_, code) = run(&[0xCD, 0x20]); // INT 20h
    assert_eq!(code, Some(0));
}

#[test]
fn a_program_can_end_through_function_0() {
    let (_, code) = run(&[
        0xB4, 0x00, // MOV AH, 00h
        0xCD, 0x21, // INT 21h
    ]);
    assert_eq!(code, Some(0));
}

#[test]
fn a_program_puts_text_on_the_screen_through_the_bios() {
    let (guest, code) = run(&[
        0xB4, 0x0E, // MOV AH, 0Eh
        0xB0, 0x48, // MOV AL, 'H'
        0xCD, 0x10, // INT 10h
        0xB4, 0x0E, // MOV AH, 0Eh
        0xB0, 0x69, // MOV AL, 'i'
        0xCD, 0x10, // INT 10h
        0xC3, // RET
    ]);
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["Hi"]);
}

/// Prints its command tail, the bytes at 81h counted by the byte at
/// 80h, and ends.
const ECHO: [u8; 23] = [
    0xBE, 0x81, 0x00, //       MOV SI, 0081h
    0x31, 0xC9, //             XOR CX, CX
    0x8A, 0x0E, 0x80, 0x00, // MOV CL, [0080h]
    0xE3, 0x07, //             JCXZ done
    0xAC, //             next: LODSB
    0xB4, 0x0E, //             MOV AH, 0Eh
    0xCD, 0x10, //             INT 10h
    0xE2, 0xF9, //             LOOP next
    0xB8, 0x00, 0x4C, // done: MOV AX, 4C00h
    0xCD, 0x21, //             INT 21h
];

#[test]
fn a_program_finds_its_arguments_in_its_psp() {
    let mut guest = Guest::new(&[("ECHO.COM", &ECHO)]);
    assert_eq!(guest.run("ECHO.COM", "hello, world"), Ok(Some(0)));
    // The tail starts with the space that followed the program's name.
    assert_eq!(guest.screen(), [" hello, world"]);
}

#[test]
fn a_program_run_with_no_arguments_finds_none() {
    let mut guest = Guest::new(&[("ECHO.COM", &ECHO)]);
    assert_eq!(guest.run("ECHO.COM", ""), Ok(Some(0)));
    assert!(guest.screen().is_empty());
}

#[test]
fn a_program_can_run_from_a_directory() {
    let mut guest = Guest::new(&[("TOOLS\\ECHO.COM", &ECHO)]);
    assert_eq!(guest.run("c:/tools/echo.com", "found"), Ok(Some(0)));
    assert_eq!(guest.screen(), [" found"]);
}

#[test]
fn a_program_learns_that_dos_is_version_5() {
    let (_, code) = run(&[
        0xB4, 0x30, // MOV AH, 30h
        0xCD, 0x21, // INT 21h       ; AL = major version
        0xB4, 0x4C, // MOV AH, 4Ch
        0xCD, 0x21, // INT 21h       ; end with it
    ]);
    assert_eq!(code, Some(5));
}

#[test]
fn a_program_can_install_an_interrupt_routine_and_call_it() {
    let (_, code) = run(&[
        0xB8, 0x60, 0x25, // 0100: MOV AX, 2560h
        0xBA, 0x0F, 0x01, // 0103: MOV DX, 010Fh
        0xCD, 0x21, //       0106: INT 21h       ; interrupt 60h -> DS:010F
        0xCD, 0x60, //       0108: INT 60h       ; AL = 7
        0xB4, 0x4C, //       010A: MOV AH, 4Ch
        0xCD, 0x21, //       010C: INT 21h       ; end with it
        0x90, //             010E: NOP
        0xB0, 0x07, //       010F: MOV AL, 07h
        0xCF, //             0111: IRET
    ]);
    assert_eq!(code, Some(7));
}

#[test]
fn a_program_can_give_memory_back_and_ask_for_some() {
    // A .COM program starts with all of memory, so it has to shrink
    // its own block before there is any to ask for.
    let (_, code) = run(&[
        0xBB, 0x00, 0x10, // 0100: MOV BX, 1000h
        0xB4, 0x4A, //       0103: MOV AH, 4Ah
        0xCD, 0x21, //       0105: INT 21h       ; keep 64 KB (ES is the PSP)
        0x72, 0x16, //       0107: JC failed
        0xBB, 0x10, 0x00, // 0109: MOV BX, 0010h
        0xB4, 0x48, //       010C: MOV AH, 48h
        0xCD, 0x21, //       010E: INT 21h       ; ask for 256 bytes
        0x72, 0x0D, //       0110: JC failed
        0x8E, 0xC0, //       0112: MOV ES, AX
        0xB4, 0x49, //       0114: MOV AH, 49h
        0xCD, 0x21, //       0116: INT 21h       ; and give them back
        0x72, 0x05, //       0118: JC failed
        0xB8, 0x00, 0x4C, // 011A: MOV AX, 4C00h
        0xCD, 0x21, //       011D: INT 21h
        0xB8, 0x01, 0x4C, // 011F: failed: MOV AX, 4C01h
        0xCD, 0x21, //       0122: INT 21h
    ]);
    assert_eq!(code, Some(0));
}

#[test]
fn a_program_with_all_of_memory_is_told_there_is_no_more() {
    let (_, code) = run(&[
        0xBB, 0x10, 0x00, // 0100: MOV BX, 0010h
        0xB4, 0x48, //       0103: MOV AH, 48h
        0xCD, 0x21, //       0105: INT 21h       ; ask for 256 bytes
        0x72, 0x05, //       0107: JC refused
        0xB8, 0xFF, 0x4C, // 0109: MOV AX, 4CFFh ; it should not work
        0xCD, 0x21, //       010C: INT 21h
        0xB4, 0x4C, //       010E: refused: MOV AH, 4Ch
        0xCD, 0x21, //       0110: INT 21h       ; end with the error code
    ]);
    // 8 is "insufficient memory".
    assert_eq!(code, Some(8));
}

#[test]
fn one_program_can_run_after_another_on_the_same_machine() {
    let mut guest = Guest::new(&[
        ("ECHO.COM", &ECHO),
        ("FIVE.COM", &[0xB8, 0x05, 0x4C, 0xCD, 0x21]),
    ]);
    assert_eq!(guest.run("ECHO.COM", "first"), Ok(Some(0)));
    assert_eq!(guest.run("FIVE.COM", ""), Ok(Some(5)));
    assert_eq!(guest.run("ECHO.COM", "second"), Ok(Some(0)));
    // The screen is not cleared between programs.
    assert_eq!(guest.screen(), [" first second"]);
}

#[test]
fn an_exe_program_cannot_be_run_yet() {
    let mut guest = Guest::new(&[("BIG.EXE", b"MZ\x90\x00\x03\x00")]);
    assert_eq!(guest.run("BIG.EXE", ""), Err(DosError::InvalidFormat));
}

#[test]
fn the_same_program_draws_the_same_picture_on_two_machines() {
    let picture = || {
        let mut guest = Guest::new(&[("ECHO.COM", &ECHO)]);
        guest.run("ECHO.COM", "same every time").unwrap();
        let emu = guest.emulator();
        (emu.cycles(), emu.framebuffer().to_vec())
    };
    assert_eq!(picture(), picture());
}

// --- The console -------------------------------------------------------

/// Runs one program with keys typed at it, and returns the machine it
/// ran on and its return code.
fn run_typing(image: &[u8], text: &str) -> (Guest, Option<u8>) {
    let mut guest = Guest::new(&[("TEST.COM", image)]);
    guest.type_text(text);
    let code = guest.run("TEST.COM", "").unwrap();
    (guest, code)
}

#[test]
fn hello_world() {
    let mut image = vec![
        0xB4, 0x09, //       0100: MOV AH, 09h
        0xBA, 0x0C, 0x01, // 0102: MOV DX, 010Ch
        0xCD, 0x21, //       0105: INT 21h       ; print the string
        0xB8, 0x00, 0x4C, // 0107: MOV AX, 4C00h
        0xCD, 0x21, //       010A: INT 21h
    ];
    image.extend_from_slice(b"Hello, world!\r\n$"); // 010C

    let (guest, code) = run(&image);
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["Hello, world!"]);
}

#[test]
fn a_program_prints_a_character_at_a_time() {
    let (guest, code) = run(&[
        0xB4, 0x02, // MOV AH, 02h
        0xB2, 0x4F, // MOV DL, 'O'
        0xCD, 0x21, // INT 21h
        0xB2, 0x09, // MOV DL, 09h      ; a tab
        0xCD, 0x21, // INT 21h
        0xB2, 0x4B, // MOV DL, 'K'
        0xCD, 0x21, // INT 21h
        0xC3, //       RET
    ]);
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["O       K"]);
}

#[test]
fn a_program_prints_through_interrupt_29h() {
    let (guest, code) = run(&[
        0xB0, 0x41, // MOV AL, 'A'
        0xCD, 0x29, // INT 29h
        0xC3, //       RET
    ]);
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["A"]);
}

#[test]
fn a_program_shows_what_is_typed_until_enter() {
    let (guest, code) = run_typing(
        &[
            0xB4, 0x01, //       0100: next: MOV AH, 01h
            0xCD, 0x21, //       0102: INT 21h       ; read a key and show it
            0x3C, 0x0D, //       0104: CMP AL, 0Dh
            0x75, 0xF8, //       0106: JNE next
            0xB8, 0x00, 0x4C, // 0108: MOV AX, 4C00h
            0xCD, 0x21, //       010B: INT 21h
        ],
        "Hi there\r",
    );
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["Hi there"]);
}

#[test]
fn a_program_waits_for_a_key_that_has_not_been_typed() {
    let reads_a_key = [
        0xB4, 0x08, // MOV AH, 08h
        0xCD, 0x21, // INT 21h       ; wait for a key
        0xB4, 0x4C, // MOV AH, 4Ch
        0xCD, 0x21, // INT 21h       ; end with it
    ];
    let mut guest = Guest::new(&[("KEY.COM", &reads_a_key)]);
    // Nothing is typed, so the program is still waiting.
    assert_eq!(guest.run_for("KEY.COM", "", 20), Ok(None));

    // A second later, someone types.
    guest.type_text("y");
    for _ in 0..3 {
        guest.step_frame();
    }
    assert_eq!(guest.emulator().exit_code(), Some(b'y'));
}

#[test]
fn a_program_polls_for_a_key_without_waiting() {
    let (_, code) = run_typing(
        &[
            0xB4, 0x06, // 0100: poll: MOV AH, 06h
            0xB2, 0xFF, // 0102: MOV DL, FFh
            0xCD, 0x21, // 0104: INT 21h       ; ZF set if no key
            0x74, 0xF8, // 0106: JZ poll
            0xB4, 0x4C, // 0108: MOV AH, 4Ch
            0xCD, 0x21, // 010A: INT 21h       ; end with the key
        ],
        "x",
    );
    assert_eq!(code, Some(b'x'));
}

#[test]
fn a_program_asks_whether_a_key_is_waiting_before_it_reads() {
    let (_, code) = run_typing(
        &[
            0xB4, 0x0B, // 0100: ask: MOV AH, 0Bh
            0xCD, 0x21, // 0102: INT 21h       ; AL = FFh if a key waits
            0x08, 0xC0, // 0104: OR AL, AL
            0x74, 0xF8, // 0106: JZ ask
            0xB4, 0x07, // 0108: MOV AH, 07h
            0xCD, 0x21, // 010A: INT 21h       ; read it
            0xB4, 0x4C, // 010C: MOV AH, 4Ch
            0xCD, 0x21, // 010E: INT 21h       ; end with it
        ],
        "7",
    );
    assert_eq!(code, Some(b'7'));
}

#[test]
fn a_key_with_no_character_arrives_as_two_bytes() {
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB4, 0x07, // MOV AH, 07h
            0xCD, 0x21, // INT 21h       ; the zero
            0x88, 0xC3, // MOV BL, AL
            0xB4, 0x07, // MOV AH, 07h
            0xCD, 0x21, // INT 21h       ; the scan code
            0x00, 0xD8, // ADD AL, BL
            0xB4, 0x4C, // MOV AH, 4Ch
            0xCD, 0x21, // INT 21h       ; end with their sum
        ],
    )]);
    guest.press(F1);
    assert_eq!(guest.run("TEST.COM", ""), Ok(Some(F1)));
}

/// Reads a line, moves down a row, and prints the line back.
const READS_A_LINE: [u8; 34] = [
    0xBA, 0x20, 0x01, //             0100: MOV DX, 0120h
    0xB4, 0x0A, //                   0103: MOV AH, 0Ah
    0xCD, 0x21, //                   0105: INT 21h       ; read a line
    0xB4, 0x02, //                   0107: MOV AH, 02h
    0xB2, 0x0A, //                   0109: MOV DL, 0Ah
    0xCD, 0x21, //                   010B: INT 21h       ; line feed
    0x31, 0xDB, //                   010D: XOR BX, BX
    0x8A, 0x1E, 0x21, 0x01, //       010F: MOV BL, [0121h] ; how many were typed
    0xC6, 0x87, 0x22, 0x01, 0x24, // 0113: MOV BYTE [BX+0122h], '$'
    0xBA, 0x22, 0x01, //             0118: MOV DX, 0122h
    0xB4, 0x09, //                   011B: MOV AH, 09h
    0xCD, 0x21, //                   011D: INT 21h       ; print it back
    0xC3, //                         011F: RET
    0x20, 0x00, //                   0120: the buffer: room for 32
];

#[test]
fn a_program_reads_a_line_and_prints_it_back() {
    let (guest, code) = run_typing(&READS_A_LINE, "hello dos\r");
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["hello dos", "hello dos"]);
}

#[test]
fn a_line_can_be_corrected_as_it_is_typed() {
    let (guest, code) = run_typing(&READS_A_LINE, "helo\x08lo\r");
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["hello", "hello"]);
}

#[test]
fn escape_starts_a_line_over() {
    let (guest, code) = run_typing(&READS_A_LINE, "oops\x1Bfine\r");
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["oops\\", "fine", "fine"]);
}

#[test]
fn ctrl_c_ends_a_program_that_is_waiting_for_a_key() {
    let (guest, code) = run_typing(
        &[
            0xB4, 0x08, // 0100: next: MOV AH, 08h
            0xCD, 0x21, // 0102: INT 21h       ; wait for a key
            0xEB, 0xFA, // 0104: JMP next      ; forever
        ],
        "ab\x03",
    );
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["^C"]);
}

#[test]
fn ctrl_c_ends_a_program_that_is_reading_a_line() {
    let (guest, code) = run_typing(&READS_A_LINE, "del \x03");
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["del ^C"]);
}

#[test]
fn a_program_with_its_own_ctrl_c_routine_carries_on() {
    let (guest, code) = run_typing(
        &[
            0xB8, 0x23, 0x25, //             0100: MOV AX, 2523h
            0xBA, 0x19, 0x01, //             0103: MOV DX, 0119h
            0xCD, 0x21, //                   0106: INT 21h       ; interrupt 23h -> 0119
            0xB4, 0x08, //                   0108: next: MOV AH, 08h
            0xCD, 0x21, //                   010A: INT 21h       ; wait for a key
            0x3C, 0x71, //                   010C: CMP AL, 'q'
            0x75, 0xF8, //                   010E: JNE next
            0xA0, 0x1F, 0x01, //             0110: MOV AL, [011Fh]
            0xB4, 0x4C, //                   0113: MOV AH, 4Ch
            0xCD, 0x21, //                   0115: INT 21h       ; end with the count
            0x90, 0x90, //                   0117: NOP / NOP
            0x2E, 0xFE, 0x06, 0x1F, 0x01, // 0119: INC BYTE CS:[011Fh]
            0xCF, //                         011E: IRET
            0x00, //                         011F: how many times Ctrl-C was typed
        ],
        "\x03a\x03q",
    );
    // Ctrl-C was typed twice and the program was not ended by either.
    assert_eq!(code, Some(2));
    assert_eq!(guest.screen(), ["^C", "^C"]);
}

#[test]
fn keys_typed_before_a_flush_are_forgotten() {
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            // Give the keys typed early time to arrive: wait for the
            // timer's count at 0040:006C to move on four times.
            0xB9, 0x04, 0x00, //             0100: MOV CX, 4
            0x31, 0xC0, //                   0103: XOR AX, AX
            0x8E, 0xC0, //                   0105: MOV ES, AX
            0x26, 0xA1, 0x6C, 0x04, //       0107: tick: MOV AX, ES:[046Ch]
            0x26, 0x3B, 0x06, 0x6C, 0x04, // 010B: same: CMP AX, ES:[046Ch]
            0x74, 0xF9, //                   0110: JE same
            0xE2, 0xF3, //                   0112: LOOP tick
            0xB8, 0x07, 0x0C, //             0114: MOV AX, 0C07h
            0xCD, 0x21, //                   0117: INT 21h       ; forget keys, then read one
            0xB4, 0x4C, //                   0119: MOV AH, 4Ch
            0xCD, 0x21, //                   011B: INT 21h       ; end with it
        ],
    )]);
    // Three keys in the first three frames, long before the flush.
    guest.type_text("abc");
    assert_eq!(guest.run_for("TEST.COM", "", 40), Ok(None));

    guest.type_text("z");
    for _ in 0..3 {
        guest.step_frame();
    }
    assert_eq!(guest.emulator().exit_code(), Some(b'z'));
}
