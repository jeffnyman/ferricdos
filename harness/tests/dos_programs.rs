//! Small DOS programs, run from start to finish.
//!
//! Each program here is a few instructions, assembled by hand, with the
//! assembly beside the bytes. DOS loads it from a drive in memory and
//! runs it on a whole machine: processor, BIOS, timer, video. The test
//! then looks at what a person would see, which is the program's
//! return code and the screen.

use ferricdos::cpu::CpuModel;
use ferricdos::host::{DateTime, DosError};
use ferricdos::{Config, MouseButton};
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
fn a_file_that_only_starts_like_an_exe_is_refused() {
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

// --- Files -------------------------------------------------------------

/// Builds a program from its code and the data that follows it. Each
/// piece of data is put at the offset it is given, counting as the
/// program does from 0100h.
fn with_data(code: &[u8], data: &[(u16, &[u8])]) -> Vec<u8> {
    let mut image = code.to_vec();
    for (offset, bytes) in data {
        let start = usize::from(*offset - 0x100);
        assert!(start >= image.len(), "data at {offset:04X} overlaps");
        image.resize(start, 0);
        image.extend_from_slice(bytes);
    }
    image
}

#[test]
fn a_program_prints_through_the_standard_output_handle() {
    let image = with_data(
        &[
            0xB4, 0x40, //       0100: MOV AH, 40h
            0xBB, 0x01, 0x00, // 0102: MOV BX, 1       ; standard output
            0xB9, 0x0D, 0x00, // 0105: MOV CX, 13
            0xBA, 0x20, 0x01, // 0108: MOV DX, 0120h
            0xCD, 0x21, //       010B: INT 21h
            0xB8, 0x00, 0x4C, // 010D: MOV AX, 4C00h
            0xCD, 0x21, //       0110: INT 21h
        ],
        &[(0x0120, b"Hello, files!")],
    );
    let (guest, code) = run(&image);
    assert_eq!(code, Some(0));
    assert_eq!(guest.screen(), ["Hello, files!"]);
}

/// Prints the file `NOTES.TXT`, sixteen bytes at a time. Ends with the
/// error code if the file cannot be opened or read.
fn types_a_file() -> Vec<u8> {
    with_data(
        &[
            0xB8, 0x00, 0x3D, // 0100: MOV AX, 3D00h   ; open to read
            0xBA, 0x40, 0x01, // 0103: MOV DX, 0140h
            0xCD, 0x21, //       0106: INT 21h
            0x72, 0x1F, //       0108: JC fail
            0x89, 0xC3, //       010A: MOV BX, AX
            0xB4, 0x3F, //       010C: more: MOV AH, 3Fh
            0xB9, 0x10, 0x00, // 010E: MOV CX, 16
            0xBA, 0x50, 0x01, // 0111: MOV DX, 0150h
            0xCD, 0x21, //       0114: INT 21h         ; read some
            0x72, 0x11, //       0116: JC fail
            0x09, 0xC0, //       0118: OR AX, AX
            0x74, 0x11, //       011A: JZ done         ; nothing left
            0x89, 0xC1, //       011C: MOV CX, AX
            0x53, //             011E: PUSH BX
            0xBB, 0x01, 0x00, // 011F: MOV BX, 1
            0xB4, 0x40, //       0122: MOV AH, 40h
            0xCD, 0x21, //       0124: INT 21h         ; print it
            0x5B, //             0126: POP BX
            0xEB, 0xE3, //       0127: JMP more
            0xB4, 0x4C, //       0129: fail: MOV AH, 4Ch
            0xCD, 0x21, //       012B: INT 21h
            0xB4, 0x3E, //       012D: done: MOV AH, 3Eh
            0xCD, 0x21, //       012F: INT 21h         ; close
            0xB8, 0x00, 0x4C, // 0131: MOV AX, 4C00h
            0xCD, 0x21, //       0134: INT 21h
        ],
        &[(0x0140, b"NOTES.TXT\0")],
    )
}

#[test]
fn a_program_prints_a_file() {
    let program = types_a_file();
    let mut guest = Guest::new(&[
        ("TYPE.COM", &program),
        (
            "NOTES.TXT",
            b"Buy milk.\r\nCall the bank about the mortgage.\r\nSleep.\r\n",
        ),
    ]);
    assert_eq!(guest.run("TYPE.COM", ""), Ok(Some(0)));
    assert_eq!(
        guest.screen(),
        ["Buy milk.", "Call the bank about the mortgage.", "Sleep."]
    );
}

#[test]
fn a_program_is_told_when_its_file_is_not_there() {
    let program = types_a_file();
    let mut guest = Guest::new(&[("TYPE.COM", &program)]);
    // 2 is "file not found".
    assert_eq!(guest.run("TYPE.COM", ""), Ok(Some(2)));
    assert_eq!(guest.screen(), [""; 0]);
}

/// Copies `IN.TXT` to `OUT.TXT`, seven bytes at a time.
fn copies_a_file() -> Vec<u8> {
    with_data(
        &[
            0xB8, 0x00, 0x3D, // 0100: MOV AX, 3D00h   ; open the source
            0xBA, 0x50, 0x01, // 0103: MOV DX, 0150h
            0xCD, 0x21, //       0106: INT 21h
            0x72, 0x2D, //       0108: JC fail
            0x89, 0xC6, //       010A: MOV SI, AX
            0xB4, 0x3C, //       010C: MOV AH, 3Ch     ; create the copy
            0x31, 0xC9, //       010E: XOR CX, CX
            0xBA, 0x58, 0x01, // 0110: MOV DX, 0158h
            0xCD, 0x21, //       0113: INT 21h
            0x72, 0x20, //       0115: JC fail
            0x89, 0xC7, //       0117: MOV DI, AX
            0xB4, 0x3F, //       0119: more: MOV AH, 3Fh
            0x89, 0xF3, //       011B: MOV BX, SI
            0xB9, 0x07, 0x00, // 011D: MOV CX, 7
            0xBA, 0x60, 0x01, // 0120: MOV DX, 0160h
            0xCD, 0x21, //       0123: INT 21h         ; read some
            0x72, 0x10, //       0125: JC fail
            0x09, 0xC0, //       0127: OR AX, AX
            0x74, 0x10, //       0129: JZ done
            0x89, 0xC1, //       012B: MOV CX, AX
            0xB4, 0x40, //       012D: MOV AH, 40h
            0x89, 0xFB, //       012F: MOV BX, DI
            0xCD, 0x21, //       0131: INT 21h         ; write it
            0x72, 0x02, //       0133: JC fail
            0xEB, 0xE2, //       0135: JMP more
            0xB4, 0x4C, //       0137: fail: MOV AH, 4Ch
            0xCD, 0x21, //       0139: INT 21h
            0xB4, 0x3E, //       013B: done: MOV AH, 3Eh
            0x89, 0xF3, //       013D: MOV BX, SI
            0xCD, 0x21, //       013F: INT 21h         ; close the source
            0xB4, 0x3E, //       0141: MOV AH, 3Eh
            0x89, 0xFB, //       0143: MOV BX, DI
            0xCD, 0x21, //       0145: INT 21h         ; close the copy
            0xB8, 0x00, 0x4C, // 0147: MOV AX, 4C00h
            0xCD, 0x21, //       014A: INT 21h
        ],
        &[(0x0150, b"IN.TXT\0"), (0x0158, b"OUT.TXT\0")],
    )
}

#[test]
fn a_program_copies_a_file() {
    let program = copies_a_file();
    let text = b"The quick brown fox jumps over the lazy dog.";
    let mut guest = Guest::new(&[("COPY.COM", &program), ("IN.TXT", text)]);
    assert_eq!(guest.run("COPY.COM", ""), Ok(Some(0)));
    assert_eq!(guest.file("OUT.TXT").unwrap(), text);
    assert_eq!(guest.file("IN.TXT").unwrap(), text);
}

#[test]
fn a_copy_replaces_a_file_that_was_there() {
    let program = copies_a_file();
    let mut guest = Guest::new(&[
        ("COPY.COM", &program),
        ("IN.TXT", b"new"),
        ("OUT.TXT", b"something much longer that was here before"),
    ]);
    assert_eq!(guest.run("COPY.COM", ""), Ok(Some(0)));
    assert_eq!(guest.file("OUT.TXT").unwrap(), b"new");
}

#[test]
fn what_one_program_writes_the_next_can_read() {
    let copy = copies_a_file();
    let show = types_a_file();
    let mut guest = Guest::new(&[
        ("COPY.COM", &copy),
        ("TYPE.COM", &show),
        ("IN.TXT", b"passed along"),
    ]);
    assert_eq!(guest.run("COPY.COM", ""), Ok(Some(0)));
    // TYPE prints NOTES.TXT, which is not there until it is renamed.
    assert_eq!(guest.run("TYPE.COM", ""), Ok(Some(2)));

    let renames = with_data(
        &[
            0xB4, 0x56, //       0100: MOV AH, 56h
            0xBA, 0x20, 0x01, // 0102: MOV DX, 0120h   ; from, at DS:DX
            0xBF, 0x30, 0x01, // 0105: MOV DI, 0130h   ; to, at ES:DI
            0xCD, 0x21, //       0108: INT 21h
            0xB4, 0x4C, //       010A: MOV AH, 4Ch
            0xCD, 0x21, //       010C: INT 21h
        ],
        &[(0x0120, b"OUT.TXT\0"), (0x0130, b"NOTES.TXT\0")],
    );
    let mut guest = Guest::new(&[
        ("COPY.COM", &copy),
        ("TYPE.COM", &show),
        ("RENAME.COM", &renames),
        ("IN.TXT", b"passed along"),
    ]);
    assert_eq!(guest.run("COPY.COM", ""), Ok(Some(0)));
    guest.run("RENAME.COM", "").unwrap();
    assert_eq!(guest.file("OUT.TXT"), None);
    assert_eq!(guest.run("TYPE.COM", ""), Ok(Some(0)));
    assert_eq!(guest.screen(), ["passed along"]);
}

#[test]
fn a_file_left_open_is_closed_when_the_program_ends() {
    let image = with_data(
        &[
            0xB4, 0x3C, //       0100: MOV AH, 3Ch
            0x31, 0xC9, //       0102: XOR CX, CX
            0xBA, 0x20, 0x01, // 0104: MOV DX, 0120h
            0xCD, 0x21, //       0107: INT 21h         ; create
            0x89, 0xC3, //       0109: MOV BX, AX
            0xB4, 0x40, //       010B: MOV AH, 40h
            0xB9, 0x04, 0x00, // 010D: MOV CX, 4
            0xBA, 0x28, 0x01, // 0110: MOV DX, 0128h
            0xCD, 0x21, //       0113: INT 21h         ; write
            0xC3, //             0115: RET             ; and never close
        ],
        &[(0x0120, b"OUT.TXT\0"), (0x0128, b"kept")],
    );
    let (mut guest, code) = run(&image);
    assert_eq!(code, Some(0));
    assert_eq!(guest.file("OUT.TXT").unwrap(), b"kept");
}

#[test]
fn a_program_adds_to_the_end_of_a_file() {
    let image = with_data(
        &[
            0xB8, 0x02, 0x3D, // 0100: MOV AX, 3D02h   ; open to read and write
            0xBA, 0x30, 0x01, // 0103: MOV DX, 0130h
            0xCD, 0x21, //       0106: INT 21h
            0x89, 0xC3, //       0108: MOV BX, AX
            0xB8, 0x02, 0x42, // 010A: MOV AX, 4202h   ; to the end
            0x31, 0xC9, //       010D: XOR CX, CX
            0x31, 0xD2, //       010F: XOR DX, DX
            0xCD, 0x21, //       0111: INT 21h         ; AX = the length
            0x50, //             0113: PUSH AX
            0xB4, 0x40, //       0114: MOV AH, 40h
            0xB9, 0x05, 0x00, // 0116: MOV CX, 5
            0xBA, 0x38, 0x01, // 0119: MOV DX, 0138h
            0xCD, 0x21, //       011C: INT 21h         ; write
            0x58, //             011E: POP AX
            0xB4, 0x4C, //       011F: MOV AH, 4Ch
            0xCD, 0x21, //       0121: INT 21h         ; end with the old length
        ],
        &[(0x0130, b"LOG.TXT\0"), (0x0138, b" more")],
    );
    let mut guest = Guest::new(&[("TEST.COM", &image), ("LOG.TXT", b"some")]);
    assert_eq!(guest.run("TEST.COM", ""), Ok(Some(4)));
    assert_eq!(guest.file("LOG.TXT").unwrap(), b"some more");
}

#[test]
fn a_program_reads_a_line_from_standard_input() {
    let (guest, code) = run_typing(
        &[
            0xB4, 0x3F, //       0100: MOV AH, 3Fh
            0x31, 0xDB, //       0102: XOR BX, BX      ; standard input
            0xB9, 0x50, 0x00, // 0104: MOV CX, 80
            0xBA, 0x00, 0x02, // 0107: MOV DX, 0200h
            0xCD, 0x21, //       010A: INT 21h         ; read a line
            0x89, 0xC1, //       010C: MOV CX, AX
            0xB4, 0x40, //       010E: MOV AH, 40h
            0xBB, 0x01, 0x00, // 0110: MOV BX, 1
            0xCD, 0x21, //       0113: INT 21h         ; print it back
            0xB4, 0x4C, //       0115: MOV AH, 4Ch
            0xCD, 0x21, //       0117: INT 21h         ; end with its length
        ],
        "hi there\r",
    );
    // Eight characters, a carriage return and a line feed.
    assert_eq!(code, Some(10));
    assert_eq!(guest.screen(), ["hi there", "hi there"]);
}

// --- Directories and the clock -------------------------------------------

/// Lists what fits the pattern at 0140h, directories included, one
/// name to a line.
fn lists_a_directory(pattern: &[u8]) -> Vec<u8> {
    with_data(
        &[
            0xB4, 0x4E, //       0100: MOV AH, 4Eh
            0xB9, 0x10, 0x00, // 0102: MOV CX, 0010h   ; and directories
            0xBA, 0x40, 0x01, // 0105: MOV DX, 0140h
            0xCD, 0x21, //       0108: INT 21h         ; find the first
            0x72, 0x22, //       010A: next: JC done
            0xBE, 0x9E, 0x00, // 010C: MOV SI, 009Eh   ; the name, in the PSP
            0xAC, //             010F: char: LODSB
            0x08, 0xC0, //       0110: OR AL, AL
            0x74, 0x08, //       0112: JZ eol
            0x88, 0xC2, //       0114: MOV DL, AL
            0xB4, 0x02, //       0116: MOV AH, 02h
            0xCD, 0x21, //       0118: INT 21h         ; print a character
            0xEB, 0xF3, //       011A: JMP char
            0xB4, 0x02, //       011C: eol: MOV AH, 02h
            0xB2, 0x0D, //       011E: MOV DL, 0Dh
            0xCD, 0x21, //       0120: INT 21h
            0xB4, 0x02, //       0122: MOV AH, 02h
            0xB2, 0x0A, //       0124: MOV DL, 0Ah
            0xCD, 0x21, //       0126: INT 21h
            0xB4, 0x4F, //       0128: MOV AH, 4Fh
            0xCD, 0x21, //       012A: INT 21h         ; find the next
            0xEB, 0xDC, //       012C: JMP next
            0xB8, 0x00, 0x4C, // 012E: done: MOV AX, 4C00h
            0xCD, 0x21, //       0131: INT 21h
        ],
        &[(0x0140, pattern)],
    )
}

#[test]
fn a_program_lists_a_directory() {
    let program = lists_a_directory(b"*.*\0");
    let mut guest = Guest::new(&[
        ("DIR.COM", &program),
        ("README.TXT", b"read me"),
        ("GAMES\\ROGUE.EXE", b"MZ"),
        ("AUTOEXEC.BAT", b""),
    ]);
    assert_eq!(guest.run("DIR.COM", ""), Ok(Some(0)));
    assert_eq!(
        guest.screen(),
        ["AUTOEXEC.BAT", "DIR.COM", "GAMES", "README.TXT"]
    );
}

#[test]
fn a_program_lists_part_of_another_directory() {
    let program = lists_a_directory(b"C:\\GAMES\\*.EXE\0");
    let mut guest = Guest::new(&[
        ("DIR.COM", &program),
        ("GAMES\\ROGUE.EXE", b"MZ"),
        ("GAMES\\HACK.EXE", b"MZ"),
        ("GAMES\\README.TXT", b"read me"),
    ]);
    assert_eq!(guest.run("DIR.COM", ""), Ok(Some(0)));
    assert_eq!(guest.screen(), ["HACK.EXE", "ROGUE.EXE"]);
}

#[test]
fn a_program_that_finds_nothing_lists_nothing() {
    let program = lists_a_directory(b"*.DOC\0");
    let mut guest = Guest::new(&[("DIR.COM", &program)]);
    assert_eq!(guest.run("DIR.COM", ""), Ok(Some(0)));
    assert_eq!(guest.screen(), [""; 0]);
}

/// The afternoon the tests' clock is set to.
const AFTERNOON: DateTime = DateTime {
    year: 1994,
    month: 6,
    day: 15,
    hour: 14,
    minute: 30,
    second: 0,
    hundredths: 0,
};

#[test]
fn a_program_makes_a_directory_and_saves_a_file_in_it() {
    let image = with_data(
        &[
            0xB4, 0x39, //       0100: MOV AH, 39h
            0xBA, 0x40, 0x01, // 0102: MOV DX, 0140h
            0xCD, 0x21, //       0105: INT 21h         ; make SAVES
            0xB4, 0x3B, //       0107: MOV AH, 3Bh
            0xBA, 0x40, 0x01, // 0109: MOV DX, 0140h
            0xCD, 0x21, //       010C: INT 21h         ; and go into it
            0xB4, 0x3C, //       010E: MOV AH, 3Ch
            0x31, 0xC9, //       0110: XOR CX, CX
            0xBA, 0x48, 0x01, // 0112: MOV DX, 0148h
            0xCD, 0x21, //       0115: INT 21h         ; create GAME.SAV there
            0x89, 0xC3, //       0117: MOV BX, AX
            0xB4, 0x40, //       0119: MOV AH, 40h
            0xB9, 0x05, 0x00, // 011B: MOV CX, 5
            0xBA, 0x58, 0x01, // 011E: MOV DX, 0158h
            0xCD, 0x21, //       0121: INT 21h         ; write
            0xB4, 0x3E, //       0123: MOV AH, 3Eh
            0xCD, 0x21, //       0125: INT 21h         ; close
            0xB4, 0x19, //       0127: MOV AH, 19h
            0xCD, 0x21, //       0129: INT 21h         ; AL = the current drive
            0xB4, 0x4C, //       012B: MOV AH, 4Ch
            0xCD, 0x21, //       012D: INT 21h         ; end with it
        ],
        &[
            (0x0140, b"SAVES\0"),
            (0x0148, b"GAME.SAV\0"),
            (0x0158, b"saved"),
        ],
    );
    let mut guest = Guest::at(AFTERNOON, &[("TEST.COM", &image)]);
    // Drive C is drive 2.
    assert_eq!(guest.run("TEST.COM", ""), Ok(Some(2)));
    assert_eq!(guest.file("SAVES\\GAME.SAV").unwrap(), b"saved");
    assert_eq!(guest.file("GAME.SAV"), None);

    // The file is dated by the machine's clock, to the two seconds a
    // DOS time is good for.
    let modified = guest.modified("SAVES\\GAME.SAV").unwrap();
    assert_eq!(
        DateTime {
            second: 0,
            ..modified
        },
        AFTERNOON
    );
    assert!(modified.second < 2);
}

#[test]
fn a_program_asks_the_date_and_the_time() {
    let day = [
        0xB4, 0x2A, // MOV AH, 2Ah
        0xCD, 0x21, // INT 21h       ; DL = the day of the month
        0x88, 0xD0, // MOV AL, DL
        0xB4, 0x4C, // MOV AH, 4Ch
        0xCD, 0x21, // INT 21h
    ];
    let hour = [
        0xB4, 0x2C, // MOV AH, 2Ch
        0xCD, 0x21, // INT 21h       ; CH = the hour
        0x88, 0xE8, // MOV AL, CH
        0xB4, 0x4C, // MOV AH, 4Ch
        0xCD, 0x21, // INT 21h
    ];
    let mut guest = Guest::at(AFTERNOON, &[("DAY.COM", &day), ("HOUR.COM", &hour)]);
    assert_eq!(guest.run("DAY.COM", ""), Ok(Some(15)));
    assert_eq!(guest.run("HOUR.COM", ""), Ok(Some(14)));
}

#[test]
fn the_clock_runs_while_a_program_does() {
    // Ends with the second it is, once the second has changed twice.
    let image = [
        0xB3, 0x02, // 0100: MOV BL, 2
        0xB4, 0x2C, // 0102: MOV AH, 2Ch
        0xCD, 0x21, // 0104: INT 21h       ; DH = the second
        0x88, 0xF7, // 0106: MOV BH, DH
        0xB4, 0x2C, // 0108: same: MOV AH, 2Ch
        0xCD, 0x21, // 010A: INT 21h
        0x38, 0xF7, // 010C: CMP BH, DH
        0x74, 0xF8, // 010E: JE same
        0x88, 0xF7, // 0110: MOV BH, DH
        0xFE, 0xCB, // 0112: DEC BL
        0x75, 0xF2, // 0114: JNZ same
        0x88, 0xF0, // 0116: MOV AL, DH
        0xB4, 0x4C, // 0118: MOV AH, 4Ch
        0xCD, 0x21, // 011A: INT 21h
    ];
    let mut guest = Guest::at(AFTERNOON, &[("TEST.COM", &image)]);
    assert_eq!(guest.run("TEST.COM", ""), Ok(Some(2)));
    // Two seconds of the machine's time is about 140 frames.
    let frames = guest.emulator().frames();
    assert!((70..=160).contains(&frames), "{frames}");
}

// --- .EXE programs, and programs that start programs ------------------

/// Builds an `.EXE` file. The program is given as its segments, each
/// padded to 16 bytes so that the next one starts a paragraph on.
/// `relocations` are the places that hold a segment number, each a
/// segment and an offset. The program starts at the beginning of the
/// first segment, and gets a stack of 256 bytes after the last.
fn exe(segments: &[&[u8]], relocations: &[(u16, u16)]) -> Vec<u8> {
    let mut module = Vec::new();
    for segment in segments {
        module.extend_from_slice(segment);
        module.resize(module.len().next_multiple_of(16), 0);
    }
    let stack_segment = (module.len() / 16) as u16;

    let header_size = (0x1C + relocations.len() * 4).next_multiple_of(16);
    let length = header_size + module.len();
    let mut image = vec![0; header_size];
    let mut put = |offset: usize, word: u16| {
        image[offset..offset + 2].copy_from_slice(&word.to_le_bytes());
    };
    put(0x00, u16::from_le_bytes(*b"MZ"));
    put(0x02, (length % 512) as u16); //            bytes in the last page
    put(0x04, length.div_ceil(512) as u16); //      pages
    put(0x06, relocations.len() as u16);
    put(0x08, (header_size / 16) as u16); //        header paragraphs
    put(0x0A, 0x0010); //                           least memory past the end: the stack
    put(0x0C, 0x0010); //                           and the most
    put(0x0E, stack_segment); //                    SS
    put(0x10, 0x0100); //                           SP
    put(0x14, 0x0000); //                           IP
    put(0x16, 0x0000); //                           CS
    put(0x18, 0x001C); //                           where the relocations are
    for (entry, (segment, offset)) in relocations.iter().enumerate() {
        put(0x1C + entry * 4, *offset);
        put(0x1C + entry * 4 + 2, *segment);
    }
    image.extend_from_slice(&module);
    image
}

/// An `.EXE` with its code and its data in separate segments. It has
/// to load `DS` itself, with a segment number DOS fixes up.
fn hello_exe() -> Vec<u8> {
    exe(
        &[
            &[
                0xB8, 0x02, 0x00, // 0000: MOV AX, 0002h   ; the data segment
                0x8E, 0xD8, //       0003: MOV DS, AX
                0xB4, 0x09, //       0005: MOV AH, 09h
                0xBA, 0x00, 0x00, // 0007: MOV DX, 0000h
                0xCD, 0x21, //       000A: INT 21h         ; print the message
                0xB8, 0x05, 0x4C, // 000C: MOV AX, 4C05h
                0xCD, 0x21, //       000F: INT 21h
            ],
            b"Hello from an EXE!$",
        ],
        // The 0002h in the first instruction.
        &[(0x0000, 0x0001)],
    )
}

#[test]
fn an_exe_program_runs() {
    let program = hello_exe();
    let mut guest = Guest::new(&[("HELLO.EXE", &program)]);
    assert_eq!(guest.run("HELLO.EXE", ""), Ok(Some(5)));
    assert_eq!(guest.screen(), ["Hello from an EXE!"]);
}

#[test]
fn an_exe_is_known_by_its_first_bytes_and_not_its_name() {
    let program = hello_exe();
    let mut guest = Guest::new(&[("HELLO.COM", &program)]);
    assert_eq!(guest.run("HELLO.COM", ""), Ok(Some(5)));
    assert_eq!(guest.screen(), ["Hello from an EXE!"]);
}

#[test]
fn an_exe_finds_its_command_line_through_es() {
    // Prints its command tail, which is in the PSP that ES points at.
    let program = exe(
        &[&[
            0x26, 0x8A, 0x0E, 0x80, 0x00, // 0000: MOV CL, ES:[0080h]  ; the length
            0x30, 0xED, //                   0005: XOR CH, CH
            0xBE, 0x81, 0x00, //             0007: MOV SI, 0081h
            0xE3, 0x0B, //                   000A: JCXZ done
            0x26, 0x8A, 0x14, //             000C: next: MOV DL, ES:[SI]
            0xB4, 0x02, //                   000F: MOV AH, 02h
            0xCD, 0x21, //                   0011: INT 21h
            0x46, //                         0013: INC SI
            0xE2, 0xF6, //                   0014: LOOP next
            0x90, //                         0016: NOP
            0xB8, 0x00, 0x4C, //             0017: done: MOV AX, 4C00h
            0xCD, 0x21, //                   001A: INT 21h
        ]],
        &[],
    );
    let mut guest = Guest::new(&[("ARGS.EXE", &program)]);
    assert_eq!(guest.run("ARGS.EXE", "one two"), Ok(Some(0)));
    assert_eq!(guest.screen(), [" one two"]);
}

/// A `.COM` program that starts the program named at 0140h and ends
/// with that program's return code, or with DOS's error code if it
/// could not be started.
///
/// A `.COM` program is given all of memory, so before it can start
/// anything it has to give most of it back. This one keeps 4 KB, and
/// moves its stack inside that first. `gives_memory_back` leaves that
/// part out, to see what happens to a program that forgets.
fn starts_a_program(child: &str, gives_memory_back: bool) -> Vec<u8> {
    let mut code = vec![
        0xBC, 0x00, 0x08, //       0100: MOV SP, 0800h
        0xB4, 0x4A, //             0103: MOV AH, 4Ah
        0xBB, 0x00, 0x01, //       0105: MOV BX, 0100h   ; keep 4 KB
        0xCD, 0x21, //             0108: INT 21h         ; ES is the PSP already
        0x8C, 0x0E, 0x64, 0x01, // 010A: MOV [0164h], CS ; fill in the segments
        0x8C, 0x0E, 0x68, 0x01, // 010E: MOV [0168h], CS ; of the three pointers
        0x8C, 0x0E, 0x6C, 0x01, // 0112: MOV [016Ch], CS
        0xB8, 0x00, 0x4B, //       0116: MOV AX, 4B00h
        0xBA, 0x40, 0x01, //       0119: MOV DX, 0140h   ; the program's name
        0xBB, 0x60, 0x01, //       011C: MOV BX, 0160h   ; what to give it
        0xCD, 0x21, //             011F: INT 21h         ; run it
        0x72, 0x08, //             0121: JC failed
        0xB4, 0x4D, //             0123: MOV AH, 4Dh
        0xCD, 0x21, //             0125: INT 21h         ; AL = its return code
        0xB4, 0x4C, //             0127: MOV AH, 4Ch
        0xCD, 0x21, //             0129: INT 21h
        0xB4, 0x4C, //             012B: failed: MOV AH, 4Ch
        0xCD, 0x21, //             012D: INT 21h         ; AL = the error
    ];
    if !gives_memory_back {
        code[3..10].fill(0x90);
    }
    let name = format!("{child}\0");
    with_data(
        &code,
        &[
            (0x0140, name.as_bytes()),
            // The command tail: a length, the characters, a return.
            (0x0150, b"\x08 for you\r"),
            // An environment of 0 means a copy of this program's own.
            // Then the tail, and two file control blocks, each an
            // offset with its segment filled in above.
            (
                0x0160,
                &[
                    0x00, 0x00, 0x50, 0x01, 0x00, 0x00, 0x80, 0x01, 0x00, 0x00, 0x90, 0x01, 0x00,
                    0x00,
                ],
            ),
        ],
    )
}

/// Prints "child:" and its command tail, and ends with code 42.
const CHILD: [u8; 43] = [
    0xB4, 0x09, //             0100: MOV AH, 09h
    0xBA, 0x24, 0x01, //       0102: MOV DX, 0124h
    0xCD, 0x21, //             0105: INT 21h         ; "child:"
    0x8A, 0x0E, 0x80, 0x00, // 0107: MOV CL, [0080h] ; the tail's length
    0x30, 0xED, //             010B: XOR CH, CH
    0xBE, 0x81, 0x00, //       010D: MOV SI, 0081h
    0xE3, 0x0A, //             0110: JCXZ done
    0x8A, 0x14, //             0112: next: MOV DL, [SI]
    0xB4, 0x02, //             0114: MOV AH, 02h
    0xCD, 0x21, //             0116: INT 21h
    0x46, //                   0118: INC SI
    0xE2, 0xF7, //             0119: LOOP next
    0x90, //                   011B: NOP
    0xB8, 0x2A, 0x4C, //       011C: done: MOV AX, 4C2Ah
    0xCD, 0x21, //             011F: INT 21h
    0x90, 0x90, //             0121: NOP / NOP
    0x90, //                   0123: NOP
    b'c', b'h', b'i', b'l', b'd', b':', b'$', // 0124
];

#[test]
fn a_program_starts_another_and_gets_its_return_code() {
    let parent = starts_a_program("CHILD.COM", true);
    let mut guest = Guest::new(&[("PARENT.COM", &parent), ("CHILD.COM", &CHILD)]);
    // The machine is done when the parent ends, and the parent ends
    // with what the child returned.
    assert_eq!(guest.run("PARENT.COM", ""), Ok(Some(42)));
    assert_eq!(guest.screen(), ["child: for you"]);
}

#[test]
fn a_program_starts_an_exe() {
    let parent = starts_a_program("HELLO.EXE", true);
    let hello = hello_exe();
    let mut guest = Guest::new(&[("PARENT.COM", &parent), ("HELLO.EXE", &hello)]);
    assert_eq!(guest.run("PARENT.COM", ""), Ok(Some(5)));
    assert_eq!(guest.screen(), ["Hello from an EXE!"]);
}

#[test]
fn a_program_that_keeps_all_of_memory_cannot_start_another() {
    let parent = starts_a_program("CHILD.COM", false);
    let mut guest = Guest::new(&[("PARENT.COM", &parent), ("CHILD.COM", &CHILD)]);
    // 8 is "insufficient memory".
    assert_eq!(guest.run("PARENT.COM", ""), Ok(Some(8)));
    assert_eq!(guest.screen(), [""; 0]);
}

#[test]
fn a_program_is_told_when_the_one_it_wants_is_not_there() {
    let parent = starts_a_program("MISSING.COM", true);
    let mut guest = Guest::new(&[("PARENT.COM", &parent)]);
    assert_eq!(guest.run("PARENT.COM", ""), Ok(Some(2)));
}

#[test]
fn a_program_can_start_a_program_that_starts_a_program() {
    let first = starts_a_program("SECOND.COM", true);
    let second = starts_a_program("CHILD.COM", true);
    let mut guest = Guest::new(&[
        ("FIRST.COM", &first),
        ("SECOND.COM", &second),
        ("CHILD.COM", &CHILD),
    ]);
    // The return code comes back up through both.
    assert_eq!(guest.run("FIRST.COM", ""), Ok(Some(42)));
    assert_eq!(guest.screen(), ["child: for you"]);
}

// --- The ANSI driver -------------------------------------------------------

/// A program that prints a string with function 09h and ends.
fn prints(text: &[u8]) -> Vec<u8> {
    let mut image = vec![
        0xB4, 0x09, //       0100: MOV AH, 09h
        0xBA, 0x0C, 0x01, // 0102: MOV DX, 010Ch
        0xCD, 0x21, //       0105: INT 21h       ; print the string
        0xB8, 0x00, 0x4C, // 0107: MOV AX, 4C00h
        0xCD, 0x21, //       010A: INT 21h
    ];
    image.extend_from_slice(text); // 010C
    image.push(b'$');
    image
}

/// What a text adventure of the time does: some text, and then a
/// status line across the top of the screen in black on gray, before
/// going back to where it was.
const STATUS_LINE: &[u8] =
    b"You are standing in an open field.\r\n\x1B[s\x1B[7m\x1B[1;1H West of House\x1B[K\x1B[0m\x1B[u>";

#[test]
fn a_program_draws_a_status_line_with_escape_sequences() {
    // The text starts on the second row, to leave the first for the
    // status line.
    let mut text = b"\x1B[2J\x1B[2;1H".to_vec();
    text.extend_from_slice(STATUS_LINE);
    let (guest, code) = run(&prints(&text));
    assert_eq!(code, Some(0));
    assert_eq!(
        guest.screen(),
        [" West of House", "You are standing in an open field.", ">"]
    );

    // The status line is black on gray from end to end, and the rest
    // is gray on black.
    let colors = |row: u32, column: u32| {
        guest
            .emulator()
            .mem()
            .read_u8(0xB8000 + (row * 80 + column) * 2 + 1)
    };
    assert_eq!(colors(0, 0), 0x70);
    assert_eq!(colors(0, 79), 0x70);
    assert_eq!(colors(1, 0), 0x07);
    assert_eq!(colors(2, 0), 0x07);
}

#[test]
fn without_the_driver_escape_sequences_are_only_text() {
    let config = Config {
        ansi: false,
        ..Config::default()
    };
    let image = prints(b"\x1B[7mHi\x1B[0m");
    let mut guest = Guest::with_config(config, DateTime::EARLIEST, &[("TEST.COM", &image)]);
    assert_eq!(guest.run("TEST.COM", ""), Ok(Some(0)));
    // The Escape character shows as a small arrow.
    assert_eq!(guest.screen(), ["\u{2190}[7mHi\u{2190}[0m"]);
}

#[test]
fn a_program_asks_the_driver_where_the_cursor_is() {
    let mut image = vec![
        0xB4, 0x09, //       0100: MOV AH, 09h
        0xBA, 0x14, 0x01, // 0102: MOV DX, 0114h
        0xCD, 0x21, //       0105: INT 21h       ; move, then ask
        0xB9, 0x04, 0x00, // 0107: MOV CX, 4
        0xB4, 0x08, //       010A: next: MOV AH, 08h
        0xCD, 0x21, //       010C: INT 21h       ; read the answer
        0xE2, 0xFA, //       010E: LOOP next
        0xB4, 0x4C, //       0110: MOV AH, 4Ch   ; end with the fourth
        0xCD, 0x21, //       0112: INT 21h
    ];
    image.extend_from_slice(b"\x1B[3;7H\x1B[6n$"); // 0114

    // The answer is Escape, a bracket, and the row as two digits, so
    // the fourth character is the 3 of row 03. Nobody types anything.
    let (guest, code) = run(&image);
    assert_eq!(code, Some(b'3'));
    assert!(guest.screen().is_empty());
}

// --- Interrupts nobody answers ---------------------------------------------

/// Asks whether there is a mouse and ends with 7 if nothing answers
/// and 6 if a driver does. The way to ask is to call the driver with
/// zero in AX. A driver answers with FFFFh. With no driver, the call
/// comes back with AX as it was.
const ASKS_FOR_A_MOUSE: [u8; 11] = [
    0xB8, 0x00, 0x00, // MOV AX, 0
    0xCD, 0x33, //       INT 33h
    0x04, 0x07, //       ADD AL, 7
    0xB4, 0x4C, //       MOV AH, 4Ch
    0xCD, 0x21, //       INT 21h
];

#[test]
fn a_program_that_asks_for_a_mouse_on_a_machine_without_one_is_told_so() {
    let config = Config {
        mouse: false,
        ..Config::default()
    };
    let files: &[(&str, &[u8])] = &[("TEST.COM", &ASKS_FOR_A_MOUSE)];
    let mut guest = Guest::with_config(config, DateTime::EARLIEST, files);
    assert_eq!(guest.run("C:\\TEST.COM", "").unwrap(), Some(7));
}

#[test]
fn a_program_that_asks_for_a_vga_finds_one() {
    // The way one game asks: function 1Bh of interrupt 10h fills a
    // table and answers 1Bh in AL, and nothing older than a VGA has
    // the function. The program ends with what came back in AL, plus
    // the number of colors the table gives for the mode.
    let (_, code) = run(&[
        0xB8, 0x00, 0x1B, // MOV AX, 1B00h
        0x31, 0xDB, //       XOR BX, BX
        0xBF, 0x00, 0x02, // MOV DI, 0200h     ; ES is ours
        0xCD, 0x10, //       INT 10h
        0x02, 0x06, 0x27, 0x02, // ADD AL, [0227h]
        0xB4, 0x4C, //       MOV AH, 4Ch
        0xCD, 0x21, //       INT 21h
    ]);
    assert_eq!(code, Some(0x1B + 16));
}

// --- The mouse -------------------------------------------------------------

#[test]
fn a_program_that_asks_for_a_mouse_finds_one() {
    let (mut guest, code) = run(&ASKS_FOR_A_MOUSE);
    assert_eq!(code, Some(6));

    // The driver stays when one program ends and the next starts.
    assert_eq!(guest.run("C:\\TEST.COM", "").unwrap(), Some(6));
}

#[test]
fn a_program_shows_the_cursor_and_it_follows_the_mouse() {
    // Reset the driver, show the cursor, wait for a key, hide the
    // cursor and end.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x00, 0x00, // MOV AX, 0
            0xCD, 0x33, //       INT 33h         ; reset
            0xB8, 0x01, 0x00, // MOV AX, 1
            0xCD, 0x33, //       INT 33h         ; show the cursor
            0xB4, 0x08, //       MOV AH, 08h
            0xCD, 0x21, //       INT 21h         ; wait for a key
            0xB8, 0x02, 0x00, // MOV AX, 2
            0xCD, 0x33, //       INT 33h         ; hide the cursor
            0xB8, 0x00, 0x4C, // MOV AX, 4C00h
            0xCD, 0x21, //       INT 21h
        ],
    )]);
    // The colors of the character at a column of row 12. The screen
    // is blank, gray on black, which is 07h. The cursor flips that
    // to 70h.
    let colors = |guest: &Guest, column: u32| {
        guest
            .emulator()
            .mem()
            .read_u8(0xB8000 + (12 * 80 + column) * 2 + 1)
    };
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");
    assert_eq!(colors(&guest, 40), 0x70);

    guest.move_mouse(-80, 0);
    assert_eq!(colors(&guest, 40), 0x07);
    assert_eq!(colors(&guest, 30), 0x70);

    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0));
    assert_eq!(colors(&guest, 30), 0x07);
}

#[test]
fn a_program_has_its_own_routine_called_when_a_button_goes_down() {
    // Hand the driver a routine to call when either button goes
    // down, wait for a key, and end with a tally the routine keeps:
    // what it was told, added up, and 20h more for every call.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x00, 0x00, //             0100 MOV AX, 0
            0xCD, 0x33, //                   0103 INT 33h       ; reset
            0xB8, 0x0C, 0x00, //             0105 MOV AX, 0Ch
            0xB9, 0x0A, 0x00, //             0108 MOV CX, 0Ah   ; both presses
            0xBA, 0x20, 0x01, //             010B MOV DX, 0120h ; ES is ours
            0xCD, 0x33, //                   010E INT 33h
            0xB4, 0x08, //                   0110 MOV AH, 08h
            0xCD, 0x21, //                   0112 INT 21h       ; wait for a key
            0xA0, 0x30, 0x01, //             0114 MOV AL, [0130h]
            0xB4, 0x4C, //                   0117 MOV AH, 4Ch
            0xCD, 0x21, //                   0119 INT 21h
            0x90, 0x90, 0x90, 0x90, 0x90, // 011B
            // The routine. It leaves AX and the rest changed, which
            // the driver has to undo.
            0x2E, 0x00, 0x06, 0x30, 0x01, //       0120 ADD CS:[0130h], AL
            0x2E, 0x80, 0x06, 0x30, 0x01, 0x20, // 0125 ADD BYTE CS:[0130h], 20h
            0x31, 0xDB, //                         012B XOR BX, BX
            0xCB, //                               012D RETF
            0x90, 0x90, //                         012E
            0x00, //                               0130 the tally
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");

    // Moving and letting go are not asked about. The two presses
    // are, a frame apart: 02h and 08h, and two calls.
    guest.move_mouse(30, 30);
    guest.step_frame();
    guest.mouse_button(MouseButton::Left, true);
    guest.step_frame();
    guest.mouse_button(MouseButton::Left, false);
    guest.step_frame();
    guest.mouse_button(MouseButton::Right, true);
    guest.step_frame();
    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0x02 + 0x08 + 0x40));
}

#[test]
fn a_program_follows_the_mouse_and_its_buttons() {
    // Reset the driver, wait for a key, then ask where the mouse is
    // and end with a code made of the column of text it is in and
    // the buttons that are down.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x00, 0x00, // MOV AX, 0
            0xCD, 0x33, //       INT 33h         ; reset
            0xB4, 0x08, //       MOV AH, 08h
            0xCD, 0x21, //       INT 21h         ; wait for a key
            0xB8, 0x03, 0x00, // MOV AX, 3
            0xCD, 0x33, //       INT 33h         ; CX across, BX buttons
            0x89, 0xC8, //       MOV AX, CX
            0xB1, 0x03, //       MOV CL, 3
            0xD3, 0xE8, //       SHR AX, CL      ; dots to columns
            0xB1, 0x06, //       MOV CL, 6
            0xD2, 0xE3, //       SHL BL, CL      ; buttons to the top
            0x08, 0xD8, //       OR AL, BL
            0xB4, 0x4C, //       MOV AH, 4Ch
            0xCD, 0x21, //       INT 21h
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");

    // From the middle of the screen, column 40, 100 mickeys left is
    // 100 dots: into column 27. The right button is held.
    guest.move_mouse(-100, 0);
    guest.mouse_button(MouseButton::Right, true);
    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0x80 | 27));
}

// --- Graphics --------------------------------------------------------------

#[test]
fn a_program_writes_to_one_plane_of_video_memory() {
    // Put the adapter's memory in its planar arrangement by hand, the
    // way a program that sets its own video mode does: graphics with
    // 64 KB at A000h, every bit of a byte let through, and writes
    // going to plane 2 alone. Then write one byte.
    let (guest, code) = run(&[
        0xBA, 0xCE, 0x03, //                   MOV DX, 3CEh  ; graphics controller
        0xB8, 0x06, 0x05, //                   MOV AX, 0506h ; register 6 = 05h
        0xEF, //                               OUT DX, AX
        0xB8, 0x08, 0xFF, //                   MOV AX, FF08h ; register 8 = FFh
        0xEF, //                               OUT DX, AX
        0xBA, 0xC4, 0x03, //                   MOV DX, 3C4h  ; sequencer
        0xB8, 0x02, 0x04, //                   MOV AX, 0402h ; register 2 = 04h
        0xEF, //                               OUT DX, AX
        0xB8, 0x00, 0xA0, //                   MOV AX, A000h
        0x8E, 0xC0, //                         MOV ES, AX
        0x26, 0xC6, 0x06, 0x10, 0x00, 0x5A, // MOV BYTE ES:[0010h], 5Ah
        0x26, 0xA0, 0x10, 0x00, //             MOV AL, ES:[0010h]
        0xB4, 0x4C, //                         MOV AH, 4Ch
        0xCD, 0x21, //                         INT 21h
    ]);
    // Read mode 0 returns plane 0, which the write did not touch.
    assert_eq!(code, Some(0x00));
    let video = guest.emulator().mem().video();
    assert_eq!(video.plane(2)[0x10], 0x5A);
    assert_eq!(video.plane(0)[0x10], 0x00);
    assert_eq!(video.plane(1)[0x10], 0x00);
    assert_eq!(video.plane(3)[0x10], 0x00);
}

#[test]
fn a_program_draws_in_256_colors() {
    // There is no BIOS call for the graphics modes yet, so the
    // program turns text mode into 320 by 200 in 256 colors by
    // changing the registers that differ, from a table of ports and
    // values. Then it draws three dots and waits for a key, so that
    // there is a frame to look at.
    let (mut guest, code) = {
        let mut guest = Guest::new(&[(
            "TEST.COM",
            &[
                0xBE, 0x30, 0x01, //       MOV SI, 0130h    ; the table
                0xB9, 0x08, 0x00, //       MOV CX, 8
                0xAD, //                next: LODSW
                0x92, //                   XCHG DX, AX      ; the port
                0xAD, //                   LODSW
                0xEF, //                   OUT DX, AX       ; register, value
                0xE2, 0xFA, //             LOOP next
                0xB8, 0x00, 0xA0, //       MOV AX, A000h
                0x8E, 0xC0, //             MOV ES, AX
                0x26, 0xC6, 0x06, 0x00, 0x00, 0x01, // MOV BYTE ES:[0000h], 1
                0x26, 0xC6, 0x06, 0x41, 0x01, 0x04, // MOV BYTE ES:[0141h], 4
                0x26, 0xC6, 0x06, 0xFF, 0xF9, 0x3F, // MOV BYTE ES:[F9FFh], 63
                0xB4, 0x08, //             MOV AH, 08h
                0xCD, 0x21, //             INT 21h          ; wait for a key
                0xB8, 0x00, 0x4C, //       MOV AX, 4C00h
                0xCD, 0x21, //             INT 21h
                0x90, 0x90, 0x90, 0x90, // (padding to 0130h)
                // Port, then register number and value.
                0xC4, 0x03, 0x01, 0x01, // sequencer 1: eight dots to a character
                0xC4, 0x03, 0x04, 0x0E, // sequencer 4: chain 4
                0xCE, 0x03, 0x05, 0x40, // graphics 5: 256 colors
                0xCE, 0x03, 0x06, 0x05, // graphics 6: graphics, at A000h
                0xD4, 0x03, 0x09, 0x41, // CRT 9: every row sent twice
                0xD4, 0x03, 0x14, 0x40, // CRT 14h: count in fours
                0xD4, 0x03, 0x17, 0xA3, // CRT 17h
                0xC4, 0x03, 0x02, 0x0F, // sequencer 2: all four planes
            ],
        )]);
        let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
        (guest, code)
    };
    assert_eq!(code, None, "the program should be waiting for a key");

    let emu = guest.emulator();
    assert_eq!(emu.frame_size(), (640, 400));
    let picture = emu.framebuffer();
    assert_eq!(picture.len(), 640 * 400);
    let dot = |x: usize, y: usize| picture[y * 640 + x];
    // Each of the program's dots is two across and two down. The
    // colors are the ones the BIOS put in the color table for text,
    // where white is the last of 64.
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        assert_eq!(dot(x, y), 0xFF00_00AA, "blue at {x}, {y}");
    }
    for (x, y) in [(2, 2), (3, 2), (2, 3), (3, 3)] {
        assert_eq!(dot(x, y), 0xFFAA_0000, "red at {x}, {y}");
    }
    for (x, y) in [(638, 398), (639, 398), (638, 399), (639, 399)] {
        assert_eq!(dot(x, y), 0xFFFF_FFFF, "white at {x}, {y}");
    }
    let lit = picture.iter().filter(|&&dot| dot != 0xFF00_0000).count();
    assert_eq!(lit, 12);

    // A key lets the program end.
    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0));
}

#[test]
fn a_program_draws_in_sixteen_colors() {
    // As for 256 colors, the program changes text mode into a
    // graphics mode by hand: here 640 by 400 in sixteen colors, a
    // bit to a dot in each of four planes. It draws one dot through
    // one plane and one through all four.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xBE, 0x31, 0x01, //       MOV SI, 0131h    ; the table
            0xB9, 0x06, 0x00, //       MOV CX, 6
            0xAD, //                next: LODSW
            0x92, //                   XCHG DX, AX      ; the port
            0xAD, //                   LODSW
            0xEF, //                   OUT DX, AX       ; register, value
            0xE2, 0xFA, //             LOOP next
            0xB8, 0x00, 0xA0, //       MOV AX, A000h
            0x8E, 0xC0, //             MOV ES, AX
            0xBA, 0xC4, 0x03, //       MOV DX, 3C4h
            0xB8, 0x02, 0x04, //       MOV AX, 0402h    ; the third plane only
            0xEF, //                   OUT DX, AX
            0x26, 0xC6, 0x06, 0x00, 0x00, 0x80, // MOV BYTE ES:[0000h], 80h
            0xB8, 0x02, 0x0F, //       MOV AX, 0F02h    ; all four planes
            0xEF, //                   OUT DX, AX
            0x26, 0xC6, 0x06, 0xFF, 0x7C, 0x01, // MOV BYTE ES:[7CFFh], 01h
            0xB4, 0x08, //             MOV AH, 08h
            0xCD, 0x21, //             INT 21h          ; wait for a key
            0xB8, 0x00, 0x4C, //       MOV AX, 4C00h
            0xCD, 0x21, //             INT 21h
            // Port, then register number and value.
            0xC4, 0x03, 0x01, 0x01, // sequencer 1: eight dots to a character
            0xC4, 0x03, 0x04, 0x06, // sequencer 4: the planes as they are
            0xCE, 0x03, 0x05, 0x00, // graphics 5: write mode 0
            0xCE, 0x03, 0x06, 0x05, // graphics 6: graphics, at A000h
            0xD4, 0x03, 0x09, 0x40, // CRT 9: every line its own row
            0xD4, 0x03, 0x17, 0xE3, // CRT 17h: count in bytes
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");

    let emu = guest.emulator();
    assert_eq!(emu.frame_size(), (640, 400));
    let picture = emu.framebuffer();
    // Color 4 is red and color 15 is white, by way of the palette
    // the BIOS set for text.
    assert_eq!(picture[0], 0xFFAA_0000);
    assert_eq!(picture[640 * 400 - 1], 0xFFFF_FFFF);
    let lit = picture.iter().filter(|&&dot| dot != 0xFF00_0000).count();
    assert_eq!(lit, 2);

    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0));
}

#[test]
fn a_program_asks_the_bios_for_256_colors() {
    // The usual way into graphics: one call to the BIOS, then bytes
    // into video memory.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x13, 0x00, //       MOV AX, 0013h
            0xCD, 0x10, //             INT 10h          ; 320 by 200, 256 colors
            0xB8, 0x00, 0xA0, //       MOV AX, A000h
            0x8E, 0xC0, //             MOV ES, AX
            0x26, 0xC6, 0x06, 0x00, 0x00, 0x0C, // MOV BYTE ES:[0000h], 0Ch
            0x26, 0xC6, 0x06, 0xFF, 0xF9, 0x28, // MOV BYTE ES:[F9FFh], 28h
            0xB4, 0x08, //             MOV AH, 08h
            0xCD, 0x21, //             INT 21h          ; wait for a key
            0xB8, 0x03, 0x00, //       MOV AX, 0003h
            0xCD, 0x10, //             INT 10h          ; back to text
            0xB4, 0x02, //             MOV AH, 02h
            0xB2, 0x21, //             MOV DL, '!'
            0xCD, 0x21, //             INT 21h
            0xB8, 0x00, 0x4C, //       MOV AX, 4C00h
            0xCD, 0x21, //             INT 21h
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");

    let emu = guest.emulator();
    assert_eq!(emu.frame_size(), (640, 400));
    let picture = emu.framebuffer();
    // Color 0Ch is the bright red of the older adapters, and 28h is
    // the pure red of the color wheel.
    for place in [0, 1, 640, 641] {
        assert_eq!(picture[place], 0xFFFF_5555);
    }
    for place in [398 * 640 + 638, 399 * 640 + 639] {
        assert_eq!(picture[place], 0xFFFF_0000);
    }
    let lit = picture.iter().filter(|&&dot| dot != 0xFF00_0000).count();
    assert_eq!(lit, 8);

    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0));
    // Text again, at the size text is, with the screen cleared.
    assert_eq!(guest.emulator().frame_size(), (720, 400));
    assert_eq!(guest.row(0), "!");
}

#[test]
fn a_program_prints_through_dos_in_a_graphics_mode() {
    // Nothing draws characters for a program in a graphics mode but
    // the BIOS, a dot at a time. DOS's print function ends up there.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x13, 0x00, // MOV AX, 0013h
            0xCD, 0x10, //       INT 10h          ; 320 by 200, 256 colors
            0xB4, 0x09, //       MOV AH, 09h
            0xBA, 0x25, 0x01, // MOV DX, 0125h
            0xCD, 0x21, //       INT 21h          ; print the message
            0xB4, 0x08, //       MOV AH, 08h
            0xCD, 0x21, //       INT 21h          ; wait for a key
            0xB8, 0x05, 0x0C, // MOV AX, 0C05h
            0xB7, 0x00, //       MOV BH, 00h
            0xB9, 0x3F, 0x01, // MOV CX, 319
            0xBA, 0xC7, 0x00, // MOV DX, 199
            0xCD, 0x10, //       INT 10h          ; a dot of color 5
            0xB4, 0x0D, //       MOV AH, 0Dh
            0xCD, 0x10, //       INT 10h          ; and read it back
            0xB4, 0x4C, //       MOV AH, 4Ch
            0xCD, 0x21, //       INT 21h
            b'H', b'i', b'$',
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");

    // The font is where interrupt vector 43h points, eight bytes to a
    // character. Each dot of it is two wide and two tall on the
    // screen, in gray.
    let emu = guest.emulator();
    let mem = emu.mem();
    let font = u32::from(mem.read_u16(0x10E)) * 16 + u32::from(mem.read_u16(0x10C));
    let picture = emu.framebuffer();
    assert_eq!(emu.frame_size(), (640, 400));
    let mut lit = 0;
    for (column, character) in [(0, b'H'), (1, b'i'), (2, b' ')] {
        for line in 0..8 {
            let shape = mem.read_u8(font + u32::from(character) * 8 + line);
            for dot in 0..8 {
                let expected = if shape & 0x80 >> dot != 0 {
                    lit += 1;
                    0xFFAA_AAAA
                } else {
                    0xFF00_0000
                };
                let place = line as usize * 2 * 640 + (column * 8 + dot) * 2;
                assert_eq!(
                    picture[place], expected,
                    "{character}, line {line}, dot {dot}"
                );
                assert_eq!(picture[place + 641], expected);
            }
        }
    }
    assert!(lit > 20, "the font should have shapes in it");

    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(5));
    assert_eq!(guest.emulator().framebuffer()[399 * 640 + 639], 0xFFAA_00AA);
}

#[test]
fn a_program_changes_a_color_through_the_bios() {
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x13, 0x00, //       MOV AX, 0013h
            0xCD, 0x10, //             INT 10h
            0xB8, 0x00, 0xA0, //       MOV AX, A000h
            0x8E, 0xC0, //             MOV ES, AX
            0x26, 0xC6, 0x06, 0x00, 0x00, 0x01, // MOV BYTE ES:[0000h], 01h
            0xB8, 0x10, 0x10, //       MOV AX, 1010h
            0xBB, 0x01, 0x00, //       MOV BX, 0001h
            0xB6, 0x3F, //             MOV DH, 3Fh      ; all the red there is
            0xB9, 0x00, 0x00, //       MOV CX, 0000h    ; no green or blue
            0xCD, 0x10, //             INT 10h          ; color 1 is now red
            0xB4, 0x08, //             MOV AH, 08h
            0xCD, 0x21, //             INT 21h          ; wait for a key
            0xB8, 0x15, 0x10, //       MOV AX, 1015h
            0xB3, 0x01, //             MOV BL, 01h
            0xCD, 0x10, //             INT 10h          ; read it back
            0x88, 0xF0, //             MOV AL, DH
            0xB4, 0x4C, //             MOV AH, 4Ch
            0xCD, 0x21, //             INT 21h
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");

    // Color 1 starts out blue, and the dot is red.
    assert_eq!(guest.emulator().framebuffer()[0], 0xFFFF_0000);

    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0x3F));
}

#[test]
fn a_program_picks_the_other_colors_of_the_four_color_mode() {
    // What a game for the first color adapter does: the mode, then
    // the set of colors it was drawn for, then bytes into memory.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x04, 0x00, //       MOV AX, 0004h
            0xCD, 0x10, //             INT 10h          ; 320 by 200, 4 colors
            0xB4, 0x0B, //             MOV AH, 0Bh
            0xB7, 0x01, //             MOV BH, 01h
            0xB3, 0x00, //             MOV BL, 00h
            0xCD, 0x10, //             INT 10h          ; green, red, brown
            0xB8, 0x00, 0xB8, //       MOV AX, B800h
            0x8E, 0xC0, //             MOV ES, AX
            0x26, 0xC6, 0x06, 0x00, 0x00, 0x80, // MOV BYTE ES:[0000h], 80h
            0xB4, 0x08, //             MOV AH, 08h
            0xCD, 0x21, //             INT 21h          ; wait for a key
            0xC3, //                   RET
        ],
    )]);
    guest.run_for("C:\\TEST.COM", "", 4).unwrap();

    // The first dot is color 2, which in this set is red, and bright
    // as the mode starts out.
    let emu = guest.emulator();
    assert_eq!(emu.frame_size(), (640, 400));
    let picture = emu.framebuffer();
    for place in [0, 1, 640, 641] {
        assert_eq!(picture[place], 0xFFFF_5555);
    }
    assert_eq!(picture[2], 0xFF00_0000);
}

#[test]
fn a_program_times_the_frames_of_a_480_line_mode() {
    // Games pace themselves by the vertical retrace. With 480 lines
    // there are sixty frames in a second and not seventy, so 120 of
    // them take two seconds: 36 ticks of the BIOS's clock and a bit.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB8, 0x12, 0x00, // MOV AX, 0012h
            0xCD, 0x10, //       INT 10h          ; 640 by 480
            0xB4, 0x00, //       MOV AH, 00h
            0xCD, 0x1A, //       INT 1Ah          ; the tick count
            0x89, 0xD3, //       MOV BX, DX
            0xBA, 0xDA, 0x03, // MOV DX, 03DAh
            0xB9, 0x78, 0x00, // MOV CX, 120
            0xEC, //       over: IN AL, DX
            0xA8, 0x08, //       TEST AL, 08h
            0x75, 0xFB, //       JNZ over         ; let a retrace end
            0xEC, //      start: IN AL, DX
            0xA8, 0x08, //       TEST AL, 08h
            0x74, 0xFB, //       JZ start         ; and the next begin
            0xE2, 0xF4, //       LOOP over
            0xB4, 0x00, //       MOV AH, 00h
            0xCD, 0x1A, //       INT 1Ah
            0x29, 0xDA, //       SUB DX, BX
            0x88, 0xD0, //       MOV AL, DL       ; ticks gone by
            0xB4, 0x4C, //       MOV AH, 4Ch
            0xCD, 0x21, //       INT 21h
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 200).unwrap();

    // Seventy frames a second would make it 31.
    assert!(matches!(code, Some(36 | 37)), "took {code:?} ticks");
}

#[test]
fn a_program_writes_in_40_columns() {
    let message: Vec<u8> = (0..45).map(|n| b'a' + n % 26).collect();
    let mut image = vec![
        0xB8, 0x01, 0x00, // MOV AX, 0001h
        0xCD, 0x10, //       INT 10h          ; 40 columns of text
        0xB4, 0x09, //       MOV AH, 09h
        0xBA, 0x11, 0x01, // MOV DX, 0111h
        0xCD, 0x21, //       INT 21h          ; print the message
        0xB4, 0x08, //       MOV AH, 08h
        0xCD, 0x21, //       INT 21h          ; wait for a key
        0xC3, //             RET
    ];
    image.extend(message);
    image.push(b'$');
    let mut guest = Guest::new(&[("TEST.COM", &image)]);
    guest.run_for("C:\\TEST.COM", "", 4).unwrap();

    // DOS wrapped the line where the screen ends.
    assert_eq!(guest.row(0), "abcdefghijklmnopqrstuvwxyzabcdefghijklmn");
    assert_eq!(guest.row(1), "opqrs");

    // The picture is as wide as ever, with each character twice as
    // wide. The top left of the 'a' is nowhere near black all the way
    // across its eighteen dots, and the cell after the fortieth is
    // the start of the same row, not a forty-first column.
    let emu = guest.emulator();
    assert_eq!(emu.frame_size(), (720, 400));
    let picture = emu.framebuffer();
    let lit_in = |left: usize, top: usize| {
        (0..16)
            .flat_map(|line| (0..18).map(move |dot| (top + line) * 720 + left + dot))
            .filter(|&place| picture[place] != 0xFF00_0000)
            .count()
    };
    assert!(lit_in(0, 0) > 0);
    assert!(lit_in(39 * 18, 0) > 0);
    // Every lit dot of the 'a' has a twin beside it.
    for line in 0..16 {
        for pair in 0..9 {
            let place = line * 720 + pair * 2;
            assert_eq!(picture[place], picture[place + 1]);
        }
    }
}

/// How many waves a second there are in stereo samples made at 48,000
/// a second, counted on the left channel.
fn hertz(samples: &[i16]) -> usize {
    let left: Vec<i16> = samples.chunks(2).map(|moment| moment[0]).collect();
    let waves = left
        .windows(2)
        .filter(|pair| pair[0] < 0 && pair[1] >= 0)
        .count();
    waves * 48_000 / left.len()
}

#[test]
fn a_program_plays_a_note_on_the_speaker_and_stops_it() {
    // What every DOS program with a beep in it does: a count for the
    // timer's third counter, two bits of port 61h to start the note,
    // and the same two bits cleared to stop it.
    let mut guest = Guest::new(&[(
        "TEST.COM",
        &[
            0xB0, 0xB6, //       MOV AL, B6h
            0xE6, 0x43, //       OUT 43h, AL     ; counter 2, square wave
            0xB0, 0x98, //       MOV AL, 98h
            0xE6, 0x42, //       OUT 42h, AL
            0xB0, 0x0A, //       MOV AL, 0Ah
            0xE6, 0x42, //       OUT 42h, AL     ; 0A98h: the A above middle C
            0xE4, 0x61, //       IN AL, 61h
            0x0C, 0x03, //       OR AL, 03h
            0xE6, 0x61, //       OUT 61h, AL     ; the note starts
            0xB4, 0x08, //       MOV AH, 08h
            0xCD, 0x21, //       INT 21h         ; wait for a key
            0xE4, 0x61, //       IN AL, 61h
            0x24, 0xFC, //       AND AL, FCh
            0xE6, 0x61, //       OUT 61h, AL     ; the note stops
            0xB4, 0x08, //       MOV AH, 08h
            0xCD, 0x21, //       INT 21h         ; wait for a key
            0xB8, 0x00, 0x4C, // MOV AX, 4C00h
            0xCD, 0x21, //       INT 21h
        ],
    )]);
    let code = guest.run_for("C:\\TEST.COM", "", 4).unwrap();
    assert_eq!(code, None, "the program should be waiting for a key");

    // Whatever was made while the machine and the program started is
    // set aside, and then half a second of the note is listened to.
    guest.audio();
    for _ in 0..35 {
        guest.step_frame();
    }
    let note = hertz(&guest.audio());
    assert!((438..=442).contains(&note), "{note} hertz");

    // After the key the note is off. The speaker takes a moment to
    // settle, and then there is nothing.
    guest.type_text("x");
    for _ in 0..40 {
        guest.step_frame();
    }
    guest.audio();
    for _ in 0..5 {
        guest.step_frame();
    }
    let after = guest.audio();
    assert!(!after.is_empty());
    assert!(after.iter().all(|sample| sample.abs() <= 1), "{after:?}");

    guest.type_text("x");
    guest.step_frame();
    assert_eq!(guest.emulator().exit_code(), Some(0));
}

// --- The processor ---------------------------------------------------------

/// A program that works out what processor it is on, the way Intel's
/// application note AP-485 says to: it tries to clear the top four
/// bits of the flags and looks at whether they stayed set. Its return
/// code has bit 0 set if they cleared, and bit 1 set if `PUSH SP`
/// stored the stack pointer from before the push. An 80286 does both.
const NAMES_ITS_PROCESSOR: [u8; 33] = [
    0x9C, //             0100: PUSHF
    0x58, //             0101: POP AX
    0x25, 0xFF, 0x0F, // 0102: AND AX, 0FFFh
    0x50, //             0105: PUSH AX
    0x9D, //             0106: POPF
    0x9C, //             0107: PUSHF
    0x58, //             0108: POP AX
    0x25, 0x00, 0xF0, // 0109: AND AX, F000h
    0x3D, 0x00, 0xF0, // 010C: CMP AX, F000h
    0xB0, 0x00, //       010F: MOV AL, 0
    0x74, 0x02, //       0111: JE stack       ; still set: an 8088
    0xB0, 0x01, //       0113: MOV AL, 1
    0x54, //             0115: stack: PUSH SP
    0x5B, //             0116: POP BX
    0x39, 0xE3, //       0117: CMP BX, SP
    0x75, 0x02, //       0119: JNE done
    0x0C, 0x02, //       011B: OR AL, 2
    0xB4, 0x4C, //       011D: done: MOV AH, 4Ch
    0xCD, 0x21, //       011F: INT 21h
];

/// Runs a program on a machine with a processor of the test's choosing.
fn run_on(cpu_model: CpuModel, image: &[u8]) -> Option<u8> {
    let config = Config {
        cpu_model,
        ..Config::default()
    };
    run_with(config, image)
}

/// Runs a program on a machine of the test's choosing.
fn run_with(config: Config, image: &[u8]) -> Option<u8> {
    let mut guest = Guest::with_config(config, DateTime::EARLIEST, &[("TEST.COM", image)]);
    guest.run("C:\\TEST.COM", "").unwrap()
}

#[test]
fn a_program_can_tell_an_80286_from_the_processors_before_it() {
    assert_eq!(run_on(CpuModel::Intel8088, &NAMES_ITS_PROCESSOR), Some(0));
    assert_eq!(run_on(CpuModel::Intel80186, &NAMES_ITS_PROCESSOR), Some(0));
    assert_eq!(run_on(CpuModel::Intel80286, &NAMES_ITS_PROCESSOR), Some(3));
}

#[test]
fn an_80286_sends_a_program_that_runs_off_its_segment_to_interrupt_13() {
    // The program points interrupt 0Dh at its own routine, then reads
    // a word at offset FFFFh. The routine ends the program with 13.
    // On an 8088 the read wraps around and the program ends with 0.
    let image = [
        0xB8, 0x0D, 0x25, // 0100: MOV AX, 250Dh
        0xBA, 0x12, 0x01, // 0103: MOV DX, 0112h
        0xCD, 0x21, //       0106: INT 21h        ; set vector 0Dh
        0xBB, 0xFF, 0xFF, // 0108: MOV BX, FFFFh
        0x8B, 0x07, //       010B: MOV AX, [BX]
        0xB8, 0x00, 0x4C, // 010D: MOV AX, 4C00h
        0xCD, 0x21, //       0110: INT 21h
        0xB8, 0x0D, 0x4C, // 0112: MOV AX, 4C0Dh
        0xCD, 0x21, //       0115: INT 21h
    ];
    assert_eq!(run_on(CpuModel::Intel8088, &image), Some(0));
    assert_eq!(run_on(CpuModel::Intel80286, &image), Some(13));
}

/// Tries five times whether memory wraps around at one megabyte, and
/// ends with the answers as a return code, one bit each, the first
/// try in bit 4 and the last in bit 0. A set bit means it wrapped.
///
/// The tries are: as the machine starts; with the gate on address
/// line 20 opened through port 92h; with it closed the same way;
/// with it opened through the keyboard controller; and after asking
/// the BIOS to close it.
///
/// A try writes 55h at 0000:0600 and AAh at FFFF:0610, which is the
/// same byte when addresses wrap and the byte a megabyte above it
/// when they do not, and then looks at which one 0000:0600 holds.
const PROBES_LINE_20: [u8; 83] = [
    0x30, 0xF6, //                         0100: XOR DH, DH
    0xE8, 0x27, 0x00, //                   0102: CALL 012Ch
    0xB0, 0x02, //                         0105: MOV AL, 02h
    0xE6, 0x92, //                         0107: OUT 92h, AL
    0xE8, 0x20, 0x00, //                   0109: CALL 012Ch
    0xB0, 0x00, //                         010C: MOV AL, 00h
    0xE6, 0x92, //                         010E: OUT 92h, AL
    0xE8, 0x19, 0x00, //                   0110: CALL 012Ch
    0xB0, 0xD1, //                         0113: MOV AL, D1h
    0xE6, 0x64, //                         0115: OUT 64h, AL   ; output port next
    0xB0, 0xDF, //                         0117: MOV AL, DFh
    0xE6, 0x60, //                         0119: OUT 60h, AL   ; with bit 1 set
    0xE8, 0x0E, 0x00, //                   011B: CALL 012Ch
    0xB8, 0x00, 0x24, //                   011E: MOV AX, 2400h
    0xCD, 0x15, //                         0121: INT 15h       ; close the gate
    0xE8, 0x06, 0x00, //                   0123: CALL 012Ch
    0x88, 0xF0, //                         0126: MOV AL, DH
    0xB4, 0x4C, //                         0128: MOV AH, 4Ch
    0xCD, 0x21, //                         012A: INT 21h
    0xD0, 0xE6, //                         012C: SHL DH, 1
    0x31, 0xC0, //                         012E: XOR AX, AX
    0x8E, 0xC0, //                         0130: MOV ES, AX
    0x26, 0xC6, 0x06, 0x00, 0x06, 0x55, // 0132: MOV BYTE ES:[0600h], 55h
    0xB8, 0xFF, 0xFF, //                   0138: MOV AX, FFFFh
    0x8E, 0xC0, //                         013B: MOV ES, AX
    0x26, 0xC6, 0x06, 0x10, 0x06, 0xAA, // 013D: MOV BYTE ES:[0610h], AAh
    0x31, 0xC0, //                         0143: XOR AX, AX
    0x8E, 0xC0, //                         0145: MOV ES, AX
    0x26, 0x80, 0x3E, 0x00, 0x06, 0xAA, // 0147: CMP BYTE ES:[0600h], AAh
    0x75, 0x03, //                         014D: JNE 0152h
    0x80, 0xCE, 0x01, //                   014F: OR DH, 01h
    0xC3, //                               0152: RET
];

#[test]
fn a_program_opens_and_closes_the_gate_on_address_line_20() {
    // An 8088 has no such line. Nothing the program does changes
    // anything, and memory wraps every time.
    assert_eq!(run_on(CpuModel::Intel8088, &PROBES_LINE_20), Some(0b11111));
    // An 80286 wraps until the gate is opened, either way, and again
    // once it is closed, either way.
    assert_eq!(run_on(CpuModel::Intel80286, &PROBES_LINE_20), Some(0b10101));
}

#[test]
fn the_gate_is_there_with_no_memory_behind_it() {
    // With the gate open the byte a megabyte up goes nowhere, which
    // to the program looks the same as going somewhere else.
    let config = Config {
        cpu_model: CpuModel::Intel80286,
        extended_memory_kb: 0,
        ..Config::default()
    };
    assert_eq!(run_with(config, &PROBES_LINE_20), Some(0b10101));
}

/// Asks the BIOS how much extended memory there is and ends with
/// the high byte of the answer, which is the count of quarter
/// megabytes, or with FFh if the BIOS has no such service.
const ASKS_FOR_EXTENDED_MEMORY: [u8; 17] = [
    0xB4, 0x88, //       0100: MOV AH, 88h
    0xCD, 0x15, //       0102: INT 15h
    0x72, 0x06, //       0104: JC 010Ch
    0x88, 0xE0, //       0106: MOV AL, AH
    0xB4, 0x4C, //       0108: MOV AH, 4Ch
    0xCD, 0x21, //       010A: INT 21h
    0xB8, 0xFF, 0x4C, // 010C: MOV AX, 4CFFh
    0xCD, 0x21, //       010F: INT 21h
];

#[test]
fn the_bios_tells_a_program_how_much_extended_memory_there_is() {
    let with = |extended_memory_kb| Config {
        cpu_model: CpuModel::Intel80286,
        extended_memory_kb,
        ..Config::default()
    };
    assert_eq!(run_with(with(1024), &ASKS_FOR_EXTENDED_MEMORY), Some(4));
    assert_eq!(run_with(with(0), &ASKS_FOR_EXTENDED_MEMORY), Some(0));
    // The default is all an 80286 can reach: 15 MB, or 3C00h KB.
    assert_eq!(
        run_on(CpuModel::Intel80286, &ASKS_FOR_EXTENDED_MEMORY),
        Some(0x3C)
    );
    // An 8088 has none to tell of, and its BIOS says so.
    assert_eq!(
        run_on(CpuModel::Intel8088, &ASKS_FOR_EXTENDED_MEMORY),
        Some(0xFF)
    );
}

/// Reads the hours, the minutes and the year from the clock chip of
/// a PC AT, and ends with their sum as a return code. The three are
/// kept as decimal digits, so on the afternoon in the test the sum
/// is 14h + 30h + 91h.
///
/// Before each read it waits until the chip says it is not in the
/// middle of moving the time on, as a careful program does.
const READS_THE_CLOCK_CHIP: [u8; 42] = [
    0x30, 0xDB, //       0100: XOR BL, BL
    0xB4, 0x04, //       0102: MOV AH, 04h      ; hours
    0xE8, 0x10, 0x00, // 0104: CALL 0117h
    0xB4, 0x02, //       0107: MOV AH, 02h      ; minutes
    0xE8, 0x0B, 0x00, // 0109: CALL 0117h
    0xB4, 0x09, //       010C: MOV AH, 09h      ; year
    0xE8, 0x06, 0x00, // 010E: CALL 0117h
    0x88, 0xD8, //       0111: MOV AL, BL
    0xB4, 0x4C, //       0113: MOV AH, 4Ch
    0xCD, 0x21, //       0115: INT 21h
    0xB0, 0x0A, //       0117: MOV AL, 0Ah      ; status register A
    0xE6, 0x70, //       0119: OUT 70h, AL
    0xE4, 0x71, //       011B: IN AL, 71h
    0xA8, 0x80, //       011D: TEST AL, 80h     ; update in progress?
    0x75, 0xF6, //       011F: JNZ 0117h
    0x88, 0xE0, //       0121: MOV AL, AH
    0xE6, 0x70, //       0123: OUT 70h, AL
    0xE4, 0x71, //       0125: IN AL, 71h
    0x00, 0xC3, //       0127: ADD BL, AL
    0xC3, //             0129: RET
];

#[test]
fn a_program_reads_the_time_from_the_clock_chip() {
    let afternoon = DateTime {
        year: 1991,
        month: 6,
        day: 9,
        hour: 14,
        minute: 30,
        second: 22,
        hundredths: 0,
    };
    let run = |cpu_model| {
        let config = Config {
            cpu_model,
            ..Config::default()
        };
        let files: &[(&str, &[u8])] = &[("TEST.COM", &READS_THE_CLOCK_CHIP)];
        let mut guest = Guest::with_config(config, afternoon, files);
        guest.run_for("C:\\TEST.COM", "", 30).unwrap()
    };

    assert_eq!(run(CpuModel::Intel80286), Some(0x14 + 0x30 + 0x91));
    // An 8088 has no such chip. Every read gives FFh, which has the
    // update flag set, so the program waits for as long as it is
    // let. What the machine reports is that it never ended.
    assert_eq!(run(CpuModel::Intel8088), None);
}
