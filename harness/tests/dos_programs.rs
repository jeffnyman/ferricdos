//! Small DOS programs, run from start to finish.
//!
//! Each program here is a few instructions, assembled by hand, with the
//! assembly beside the bytes. DOS loads it from a drive in memory and
//! runs it on a whole machine: processor, BIOS, timer, video. The test
//! then looks at what a person would see, which is the program's
//! return code and the screen.

use ferricdos::host::DosError;
use ferricdos_harness::guest::Guest;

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
