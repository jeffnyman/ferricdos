//! Tests of what the 80286 does differently from the processors
//! before it, in real mode.
//!
//! Nearly all of it was found by running the tests recorded from a
//! real 80286 (the SingleStepTests 80286 suite) and looking at what
//! disagreed. Those tests are not kept in this repository, so each
//! finding has a small test of its own here.

use super::interrupt;
use super::{Cpu, CpuModel, Flags, Reg8, Reg16, SegReg};
use crate::memory::Memory;

/// An 80286 about to execute `code` at `1000:0100`, with its stack at
/// `2000:0100`, DS at `3000` and ES at `4000`. Every exception's
/// vector points at `F000:` plus the exception's number.
fn machine_with(code: &[u8]) -> (Cpu, Memory) {
    let mut cpu = Cpu::new(CpuModel::Intel80286);
    cpu.regs.set_seg(SegReg::CS, 0x1000);
    cpu.regs.set_seg(SegReg::SS, 0x2000);
    cpu.regs.set_seg(SegReg::DS, 0x3000);
    cpu.regs.set_seg(SegReg::ES, 0x4000);
    cpu.regs.set16(Reg16::SP, 0x0100);
    cpu.ip = 0x0100;
    let mut mem = Memory::new();
    mem.load(0x10100, code);
    for vector in 0..16u16 {
        mem.write_u16(u32::from(vector) * 4, vector);
        mem.write_u16(u32::from(vector) * 4 + 2, 0xF000);
    }
    (cpu, mem)
}

/// Checks that the processor is in an exception's routine, and that
/// the return address it was handed is the start of the instruction.
fn assert_raised(cpu: &Cpu, mem: &Memory, vector: u8) {
    assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000, "not in a routine");
    assert_eq!(cpu.ip, u16::from(vector), "the wrong exception");
    let sp = u32::from(cpu.regs.get16(Reg16::SP));
    assert_eq!(mem.read_u16(0x20000 + sp), 0x0100);
    assert_eq!(mem.read_u16(0x20000 + sp + 2), 0x1000);
}

#[test]
fn the_top_four_flag_bits_read_as_zeros() {
    // PUSHF, on an 80286 and then an 8088.
    let (mut cpu, mut mem) = machine_with(&[0x9C]);
    cpu.flags = Flags::CF;
    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(mem.read_u16(0x200FE), 0x0003);

    let mut old = Cpu::new(CpuModel::Intel8088);
    old.flags = Flags::CF;
    assert_eq!(old.flags_image(), 0xF003);
}

#[test]
fn push_sp_stores_sp_as_it_was_before_the_push() {
    // PUSH SP as 54 and as FF F4.
    for code in [&[0x54][..], &[0xFF, 0xF4]] {
        let (mut cpu, mut mem) = machine_with(code);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
        assert_eq!(mem.read_u16(0x200FE), 0x0100, "{code:02X?}");
    }
}

#[test]
fn a_shift_count_is_cut_to_five_bits() {
    // SHL AX, CL with CL = 21h shifts by one.
    let (mut cpu, mut mem) = machine_with(&[0xD3, 0xE0]);
    cpu.regs.set16(Reg16::AX, 0x0003);
    cpu.regs.set8(Reg8::CL, 0x21);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x0006);
}

#[test]
fn the_empty_slot_in_the_shift_group_shifts_left() {
    // D1 F0 is the undocumented member, on AX.
    let (mut cpu, mut mem) = machine_with(&[0xD1, 0xF0]);
    cpu.regs.set16(Reg16::AX, 0x4001);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x8002);
}

#[test]
fn d6_fills_al_with_the_carry_flag() {
    let (mut cpu, mut mem) = machine_with(&[0xD6]);
    cpu.flags = Flags::CF;

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get8(Reg8::AL), 0xFF);
}

#[test]
fn a_word_at_the_end_of_a_segment_cannot_be_read() {
    // MOV AX, [BX] with BX = FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0x8B, 0x07]);
    cpu.regs.set16(Reg16::BX, 0xFFFF);
    cpu.regs.set16(Reg16::AX, 0x1234);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
}

#[test]
fn a_word_at_the_end_of_a_segment_cannot_be_written() {
    // MOV [BX], AX with BX = FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0x89, 0x07]);
    cpu.regs.set16(Reg16::BX, 0xFFFF);
    cpu.regs.set16(Reg16::AX, 0x1234);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    assert_eq!(mem.read_u8(0x3FFFF), 0);
    assert_eq!(mem.read_u8(0x30000), 0);
}

#[test]
fn a_byte_at_the_end_of_a_segment_is_no_trouble() {
    // MOV AL, [BX] with BX = FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0x8A, 0x07]);
    cpu.regs.set16(Reg16::BX, 0xFFFF);
    mem.write_u8(0x3FFFF, 0x77);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get8(Reg8::AL), 0x77);
    assert_eq!(cpu.ip, 0x0102);
}

#[test]
fn the_stack_segment_gets_the_general_exception_too() {
    // XOR [BP+DI], BX with the word at SS:FFFFh. Intel's manual has
    // exception 12 for the stack segment. The real processor's
    // recorded tests have 13.
    let (mut cpu, mut mem) = machine_with(&[0x31, 0x1B]);
    cpu.regs.set16(Reg16::BP, 0x0000);
    cpu.regs.set16(Reg16::DI, 0xFFFF);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
}

#[test]
fn popping_a_word_from_the_end_of_the_stack_segment_raises_an_exception() {
    // POP ES with SP = FFFFh. The three pushes that enter the routine
    // wrap around and land below.
    let (mut cpu, mut mem) = machine_with(&[0x07]);
    cpu.regs.set16(Reg16::SP, 0xFFFF);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    assert_eq!(cpu.regs.get16(Reg16::SP), 0xFFF9);
    assert_eq!(cpu.regs.seg(SegReg::ES), 0x4000);
}

#[test]
fn an_exception_undoes_what_the_instruction_had_done() {
    // ADD [BX], AX with BX = FFFFh: the flags are not touched.
    let (mut cpu, mut mem) = machine_with(&[0x01, 0x07]);
    cpu.regs.set16(Reg16::BX, 0xFFFF);
    cpu.regs.set16(Reg16::AX, 0xFFFF);
    cpu.flags = Flags::ZF | Flags::IF;

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    assert_eq!(
        mem.read_u16(0x200FE),
        (Flags::ZF | Flags::IF).image() & 0x0FFF
    );
    // Entering the routine clears the interrupt flag, as ever.
    assert_eq!(cpu.flags, Flags::ZF);
}

#[test]
fn pop_into_memory_that_cannot_be_written_still_pops() {
    // POP [SI] with SI = FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0x8F, 0x04]);
    cpu.regs.set16(Reg16::SI, 0xFFFF);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    // Up two for the pop, down six for the exception.
    assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FC);
}

#[test]
fn encodings_that_mean_nothing_raise_the_invalid_opcode_exception() {
    for code in [
        // LEA, LES, LDS and BOUND with a register where memory goes.
        &[0x8D, 0xC0][..],
        &[0xC4, 0xC0],
        &[0xC5, 0xC0],
        &[0x62, 0xC0],
        // POP and the two MOVs of an immediate, with a reg field
        // other than zero.
        &[0x8F, 0xC8],
        &[0xC6, 0xC8, 0x12],
        &[0xC7, 0xC8, 0x12, 0x34],
        // A seventh segment register, and loading CS with MOV.
        &[0x8C, 0xF0],
        &[0x8E, 0xF0],
        &[0x8E, 0xC8],
        // The empty last slot of the FF group.
        &[0xFF, 0xF8],
        // Opcodes the 80286 has nothing for.
        &[0x64],
        &[0x66],
    ] {
        let (mut cpu, mut mem) = machine_with(code);
        let before = cpu.regs;

        assert_eq!(cpu.step(&mut mem), Ok(()), "{code:02X?}");
        assert_eq!(cpu.ip, u16::from(interrupt::INVALID_OPCODE), "{code:02X?}");
        assert_raised(&cpu, &mem, interrupt::INVALID_OPCODE);
        assert_eq!(cpu.regs.get16(Reg16::AX), before.get16(Reg16::AX));
        assert_eq!(cpu.regs.get16(Reg16::CX), before.get16(Reg16::CX));
    }
}

#[test]
fn an_instruction_of_ten_bytes_runs_and_one_of_eleven_does_not() {
    // ADD word [BX+1234h], 5678h is six bytes. Segment prefixes in
    // front make it as long as wanted.
    let instruction = [0x81, 0x87, 0x34, 0x12, 0x78, 0x56];
    for (prefixes, runs) in [(4, true), (5, false)] {
        let mut code = vec![0x3E; prefixes];
        code.extend_from_slice(&instruction);
        let (mut cpu, mut mem) = machine_with(&code);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        if runs {
            assert_eq!(cpu.ip, 0x010A);
            assert_eq!(mem.read_u16(0x31234), 0x5678);
        } else {
            assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
            assert_eq!(mem.read_u16(0x31234), 0);
        }
    }
}

#[test]
fn a_jump_is_not_mistaken_for_a_long_instruction() {
    // JMP far ahead: IP moves a long way, the instruction is 3 bytes.
    let (mut cpu, mut mem) = machine_with(&[0xE9, 0x00, 0x20]);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.ip, 0x2103);
}

#[test]
fn a_divide_error_points_back_at_the_division() {
    // DIV BL with BL = 0.
    let (mut cpu, mut mem) = machine_with(&[0xF6, 0xF3]);
    cpu.regs.set16(Reg16::AX, 0x1234);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::DIVIDE_ERROR);
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
}

#[test]
fn bound_points_back_at_itself_and_raises_an_exception() {
    // BOUND AX, [0010h] with limits 0 and 5 and AX = 6.
    let (mut cpu, mut mem) = machine_with(&[0x62, 0x06, 0x10, 0x00]);
    cpu.regs.set16(Reg16::AX, 6);
    mem.write_u16(0x30012, 5);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::BOUND_RANGE);
}

#[test]
fn signed_division_allows_the_most_negative_quotient() {
    // IDIV BL: -128 divided by 1. The 8088 calls this an error.
    let (mut cpu, mut mem) = machine_with(&[0xF6, 0xFB]);
    cpu.regs.set16(Reg16::AX, 0xFF80);
    cpu.regs.set8(Reg8::BL, 0x01);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x0080);
    assert_eq!(cpu.ip, 0x0102);
}

#[test]
fn signed_division_still_refuses_a_quotient_too_large() {
    // IDIV BL: +128 divided by 1, and 300 divided by 2.
    for (ax, bl) in [(0x0080, 0x01), (300, 2)] {
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xFB]);
        cpu.regs.set16(Reg16::AX, ax);
        cpu.regs.set8(Reg8::BL, bl);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_raised(&cpu, &mem, interrupt::DIVIDE_ERROR);
        assert_eq!(cpu.regs.get16(Reg16::AX), ax);
    }
}

#[test]
fn signed_division_has_the_flaw_the_real_processor_has() {
    // The four byte divisions recorded from a real 80286 that should
    // have been errors: AX, the divisor, and the AX that came out.
    for (ax, divisor, result) in [
        (0x81C1, 0x7C, 0xC180),
        (0x8C60, 0x67, 0xE080),
        (0xB0E3, 0x1E, 0xE380),
        (0x63B9, 0xB9, 0x3980),
    ] {
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xFB]);
        cpu.regs.set16(Reg16::AX, ax);
        cpu.regs.set8(Reg8::BL, divisor);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(
            cpu.regs.get16(Reg16::AX),
            result,
            "{ax:04X} / {divisor:02X}"
        );
        assert_eq!(cpu.ip, 0x0102);
    }
}

#[test]
fn a_repeat_prefix_leaves_a_signed_quotient_alone() {
    // REP IDIV BL: 7 divided by 2.
    let (mut cpu, mut mem) = machine_with(&[0xF3, 0xF6, 0xFB]);
    cpu.regs.set16(Reg16::AX, 7);
    cpu.regs.set8(Reg8::BL, 2);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x0103);
}

#[test]
fn aam_by_zero_leaves_flags_that_describe_half_of_al() {
    // AAM 0 with AL = 9Ah. Half of it is 4Dh: not zero, not negative,
    // and with an even number of bits set.
    let (mut cpu, mut mem) = machine_with(&[0xD4, 0x00]);
    cpu.regs.set16(Reg16::AX, 0xB09A);
    cpu.flags = Flags::ZF | Flags::SF;

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::DIVIDE_ERROR);
    assert_eq!(cpu.regs.get16(Reg16::AX), 0xB09A);
    let kept = Flags::ZF | Flags::SF | Flags::PF;
    assert_eq!(cpu.flags & kept, Flags::PF);
    // The same three flags, as pushed: bits 6, 7 and 2.
    assert_eq!(mem.read_u16(0x200FE) & 0x00C4, 0x0004);
}

#[test]
fn das_sets_the_carry_when_the_low_digit_borrows_from_beyond_al() {
    // AL = 00h with the auxiliary carry set: 00h - 06h = FAh.
    let (mut cpu, mut mem) = machine_with(&[0x2F]);
    cpu.regs.set16(Reg16::AX, 0x0000);
    cpu.flags = Flags::AF;

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get8(Reg8::AL), 0xFA);
    assert!(cpu.flags.contains(Flags::CF));
}

#[test]
fn das_tests_the_high_digit_against_99h_whatever_the_auxiliary_carry() {
    // AL = 9Bh with the auxiliary carry set. The 8088 lets anything
    // up to 9Fh through here. The 80286 corrects the high digit.
    let (mut cpu, mut mem) = machine_with(&[0x2F]);
    cpu.regs.set16(Reg16::AX, 0xFE9B);
    cpu.flags = Flags::AF;

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0xFE35);
    assert!(cpu.flags.contains(Flags::CF));
}

#[test]
fn aaa_carries_out_of_al_into_ah() {
    // AL = FFh: adding 6 carries, and AH goes up by two, not one.
    let (mut cpu, mut mem) = machine_with(&[0x37]);
    cpu.regs.set16(Reg16::AX, 0x00FF);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x0205);
}

#[test]
fn aas_borrows_from_ah_for_al() {
    // AL = 03h with the auxiliary carry set: taking 6 borrows, and
    // AH goes down by two.
    let (mut cpu, mut mem) = machine_with(&[0x3F]);
    cpu.regs.set16(Reg16::AX, 0x0503);
    cpu.flags = Flags::AF;

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x030D);
}

#[test]
fn a_coprocessor_instruction_checks_its_operand_as_a_word() {
    // ESC with its operand at DS:FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0xD8, 0x3C]);
    cpu.regs.set16(Reg16::SI, 0xFFFF);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
}

/// Runs a word string instruction that cannot finish and checks what
/// it leaves in SI, DI and CX.
fn assert_string_fault(code: &[u8], start: (u16, u16, u16), end: (u16, u16, u16)) {
    let (mut cpu, mut mem) = machine_with(code);
    cpu.regs.set16(Reg16::SI, start.0);
    cpu.regs.set16(Reg16::DI, start.1);
    cpu.regs.set16(Reg16::CX, start.2);
    cpu.regs.set16(Reg16::AX, 0x1234);
    cpu.flags = Flags::ZF;

    assert_eq!(cpu.step(&mut mem), Ok(()), "{code:02X?}");
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    let left = (
        cpu.regs.get16(Reg16::SI),
        cpu.regs.get16(Reg16::DI),
        cpu.regs.get16(Reg16::CX),
    );
    assert_eq!(left, end, "{code:02X?} from {start:04X?}");
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
    assert_eq!(cpu.flags, Flags::ZF);
}

#[test]
fn a_string_step_that_fails_leaves_the_registers_it_used_moved() {
    // MOVSW reads the source first.
    assert_string_fault(&[0xA5], (0xFFFF, 0x0010, 9), (0x0001, 0x0010, 9));
    assert_string_fault(&[0xA5], (0x0010, 0xFFFF, 9), (0x0012, 0x0001, 9));
    // CMPSW reads the destination first.
    assert_string_fault(&[0xA7], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 9));
    assert_string_fault(&[0xA7], (0xFFFF, 0x0010, 9), (0x0001, 0x0012, 9));
    // STOSW, LODSW, SCASW, INSW and OUTSW use one register.
    assert_string_fault(&[0xAB], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 9));
    assert_string_fault(&[0xAD], (0xFFFF, 0x0010, 9), (0x0001, 0x0010, 9));
    assert_string_fault(&[0xAF], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 9));
    assert_string_fault(&[0x6D], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 9));
    assert_string_fault(&[0x6F], (0xFFFF, 0x0010, 9), (0x0001, 0x0010, 9));
}

#[test]
fn a_string_step_that_fails_moves_down_when_the_direction_flag_says_so() {
    // STD, then LODSW with SI = FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0xAD]);
    cpu.regs.set16(Reg16::SI, 0xFFFF);
    cpu.flags = Flags::DF;

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    assert_eq!(cpu.regs.get16(Reg16::SI), 0xFFFD);
}

#[test]
fn a_repeat_counts_the_step_that_failed() {
    // A read that fails is counted once.
    assert_string_fault(&[0xF3, 0xA5], (0xFFFF, 0x0010, 9), (0x0001, 0x0010, 8));
    assert_string_fault(&[0xF3, 0xAD], (0xFFFF, 0x0010, 9), (0x0001, 0x0010, 8));
    assert_string_fault(&[0xF3, 0xAF], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 8));
    assert_string_fault(&[0xF3, 0x6F], (0xFFFF, 0x0010, 9), (0x0001, 0x0010, 8));
    assert_string_fault(&[0xF3, 0xA7], (0xFFFF, 0x0010, 9), (0x0001, 0x0012, 8));
    // A write that fails is found out a step late, and counted twice.
    assert_string_fault(&[0xF3, 0xA5], (0x0010, 0xFFFF, 9), (0x0012, 0x0001, 7));
    assert_string_fault(&[0xF3, 0xAB], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 7));
    assert_string_fault(&[0xF3, 0x6D], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 7));
    // With one step left, the count goes past zero.
    assert_string_fault(&[0xF3, 0xAB], (0x0010, 0xFFFF, 1), (0x0010, 0x0001, 0xFFFF));
    // CMPSW failing on its first read has not counted anything yet.
    assert_string_fault(&[0xF3, 0xA7], (0x0010, 0xFFFF, 9), (0x0010, 0x0001, 9));
}

#[test]
fn a_repeat_fails_partway_with_the_earlier_steps_done() {
    // REP MOVSW from SI = FFFBh: two words are copied, and the third
    // is at FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0xF3, 0xA5]);
    cpu.regs.set16(Reg16::SI, 0xFFFB);
    cpu.regs.set16(Reg16::DI, 0x0010);
    cpu.regs.set16(Reg16::CX, 5);
    mem.write_u16(0x3FFFB, 0x1111);
    mem.write_u16(0x3FFFD, 0x2222);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
    assert_eq!(mem.read_u16(0x40010), 0x1111);
    assert_eq!(mem.read_u16(0x40012), 0x2222);
    assert_eq!(cpu.regs.get16(Reg16::SI), 0x0001);
    assert_eq!(cpu.regs.get16(Reg16::DI), 0x0014);
    assert_eq!(cpu.regs.get16(Reg16::CX), 2);
}

#[test]
fn a_repeat_with_nothing_to_do_does_not_fail() {
    // REP MOVSW with CX = 0 and SI = FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0xF3, 0xA5]);
    cpu.regs.set16(Reg16::SI, 0xFFFF);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.ip, 0x0102);
    assert_eq!(cpu.regs.get16(Reg16::SI), 0xFFFF);
}

#[test]
fn byte_string_instructions_run_to_the_end_of_the_segment() {
    // MOVSB with SI = FFFFh.
    let (mut cpu, mut mem) = machine_with(&[0xA4]);
    cpu.regs.set16(Reg16::SI, 0xFFFF);
    mem.write_u8(0x3FFFF, 0x5A);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(mem.read_u8(0x40000), 0x5A);
    assert_eq!(cpu.regs.get16(Reg16::SI), 0x0000);
}

#[test]
fn the_older_processors_wrap_at_the_end_of_a_segment() {
    // MOV AX, [BX] with BX = FFFFh, on an 8088.
    let mut cpu = Cpu::new(CpuModel::Intel8088);
    cpu.regs.set_seg(SegReg::CS, 0x1000);
    cpu.regs.set_seg(SegReg::DS, 0x3000);
    cpu.ip = 0x0100;
    cpu.regs.set16(Reg16::BX, 0xFFFF);
    let mut mem = Memory::new();
    mem.load(0x10100, &[0x8B, 0x07]);
    mem.write_u8(0x3FFFF, 0x34);
    mem.write_u8(0x30000, 0x12);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
}

#[test]
fn an_address_above_a_megabyte_is_reached_when_line_20_is_open() {
    // MOV AL, [0010h] with DS = FFFFh is address 100000h.
    let (mut cpu, _) = machine_with(&[]);
    cpu.regs.set_seg(SegReg::DS, 0xFFFF);
    let mut mem = Memory::with_megabytes(2);
    mem.load(0x10100, &[0xA0, 0x10, 0x00, 0xA0, 0x10, 0x00]);
    mem.write_u8(0x000000, 0x11);
    mem.set_line_20(true);
    mem.write_u8(0x100000, 0x22);
    mem.set_line_20(false);

    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get8(Reg8::AL), 0x11);

    mem.set_line_20(true);
    assert_eq!(cpu.step(&mut mem), Ok(()));
    assert_eq!(cpu.regs.get8(Reg8::AL), 0x22);
}
