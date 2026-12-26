//! Runs recorded single-instruction tests against the processor.
//!
//! Each test gives a machine state and the state a real processor was in
//! after executing from it. Running one means loading the first state,
//! executing one instruction, and comparing against the second.

use std::collections::BTreeMap;

use ferricdos::cpu::{Cpu, CpuModel, Flags, Reg16, SegReg, StepError};
use ferricdos::{Config, Emulator, Firmware};

use crate::moo::{Register, RegisterValues, Test};

/// What happened when a test was run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The processor ended in the recorded state.
    Passed,
    /// The processor could not execute the instruction, so there is
    /// nothing to compare. This is "not written yet", not "wrong".
    Skipped(StepError),
    /// The processor ended in a different state. Each entry describes one
    /// register or memory byte that differs.
    Failed(Vec<String>),
}

/// Runs one test on a fresh machine.
///
/// `file_masks` are the masks that apply to every test in the file the test
/// came from. A mask clears the bits of a register that the real processor
/// leaves undefined, so that those bits are not compared.
pub fn run(test: &Test, file_masks: &RegisterValues, model: CpuModel) -> Outcome {
    let mut emu = Emulator::new(Config {
        cpu_model: model,
        // The tests set every byte they care about, including ones
        // where a BIOS would be.
        firmware: Firmware::None,
        ..Config::default()
    });

    for register in Register::ALL {
        // The reader rejects tests that lack a starting register.
        let value = test.initial_regs.get(register).unwrap_or(0);
        write_register(emu.cpu_mut(), register, value);
    }
    for &(address, value) in &test.initial_ram {
        emu.mem_mut().write_u8(address, value);
    }

    if let Err(error) = emu.step_instruction() {
        return Outcome::Skipped(error);
    }

    let mut differences = Vec::new();

    for register in Register::ALL {
        // A register missing from the final state is one that did not change.
        let expected = test
            .final_regs
            .get(register)
            .or(test.initial_regs.get(register))
            .unwrap_or(0);
        let actual = read_register(emu.cpu(), register);
        let mask = file_masks.get(register).unwrap_or(0xFFFF)
            & test.final_masks.get(register).unwrap_or(0xFFFF);

        if expected & mask != actual & mask {
            differences.push(format!(
                "{}: expected {expected:04X}, got {actual:04X} (mask {mask:04X})",
                register.name()
            ));
        }
    }

    // Memory that is not in the final state should still hold its initial
    // value, so check every byte the test mentions at all.
    let mut expected_ram = BTreeMap::new();
    expected_ram.extend(test.initial_ram.iter().copied());
    expected_ram.extend(test.final_ram.iter().copied());

    for (address, expected) in expected_ram {
        let actual = emu.mem().read_u8(address);
        if expected != actual {
            differences.push(format!(
                "memory {address:05X}: expected {expected:02X}, got {actual:02X}"
            ));
        }
    }

    if differences.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed(differences)
    }
}

fn write_register(cpu: &mut Cpu, register: Register, value: u16) {
    match register {
        Register::Ax => cpu.regs.set16(Reg16::AX, value),
        Register::Bx => cpu.regs.set16(Reg16::BX, value),
        Register::Cx => cpu.regs.set16(Reg16::CX, value),
        Register::Dx => cpu.regs.set16(Reg16::DX, value),
        Register::Cs => cpu.regs.set_seg(SegReg::CS, value),
        Register::Ss => cpu.regs.set_seg(SegReg::SS, value),
        Register::Ds => cpu.regs.set_seg(SegReg::DS, value),
        Register::Es => cpu.regs.set_seg(SegReg::ES, value),
        Register::Sp => cpu.regs.set16(Reg16::SP, value),
        Register::Bp => cpu.regs.set16(Reg16::BP, value),
        Register::Si => cpu.regs.set16(Reg16::SI, value),
        Register::Di => cpu.regs.set16(Reg16::DI, value),
        Register::Ip => cpu.ip = value,
        Register::Flags => cpu.flags = Flags::from_image(value),
    }
}

fn read_register(cpu: &Cpu, register: Register) -> u16 {
    match register {
        Register::Ax => cpu.regs.get16(Reg16::AX),
        Register::Bx => cpu.regs.get16(Reg16::BX),
        Register::Cx => cpu.regs.get16(Reg16::CX),
        Register::Dx => cpu.regs.get16(Reg16::DX),
        Register::Cs => cpu.regs.seg(SegReg::CS),
        Register::Ss => cpu.regs.seg(SegReg::SS),
        Register::Ds => cpu.regs.seg(SegReg::DS),
        Register::Es => cpu.regs.seg(SegReg::ES),
        Register::Sp => cpu.regs.get16(Reg16::SP),
        Register::Bp => cpu.regs.get16(Reg16::BP),
        Register::Si => cpu.regs.get16(Reg16::SI),
        Register::Di => cpu.regs.get16(Reg16::DI),
        Register::Ip => cpu.ip,
        Register::Flags => cpu.flags.image(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `nop` at `1000:0100` with every other register zero.
    fn nop_test() -> Test {
        let mut test = Test {
            name: "nop".to_owned(),
            bytes: vec![0x90],
            initial_ram: vec![(0x10100, 0x90)],
            ..Test::default()
        };
        for register in Register::ALL {
            test.initial_regs.set(register, 0);
        }
        test.initial_regs.set(Register::Cs, 0x1000);
        test.initial_regs.set(Register::Ip, 0x0100);
        test.initial_regs.set(Register::Flags, 0xF002);
        test.final_regs.set(Register::Ip, 0x0101);
        test
    }

    fn run_8088(test: &Test) -> Outcome {
        run(test, &RegisterValues::default(), CpuModel::Intel8088)
    }

    #[test]
    fn a_correct_result_passes() {
        assert_eq!(run_8088(&nop_test()), Outcome::Passed);
    }

    #[test]
    fn a_wrong_register_is_reported() {
        let mut test = nop_test();
        test.final_regs.set(Register::Ax, 0x1234);

        let Outcome::Failed(differences) = run_8088(&test) else {
            panic!("the test should have failed");
        };
        assert_eq!(differences, ["ax: expected 1234, got 0000 (mask FFFF)"]);
    }

    #[test]
    fn a_wrong_memory_byte_is_reported() {
        let mut test = nop_test();
        test.final_ram.push((0x00400, 0x55));

        let Outcome::Failed(differences) = run_8088(&test) else {
            panic!("the test should have failed");
        };
        assert_eq!(differences, ["memory 00400: expected 55, got 00"]);
    }

    #[test]
    fn a_per_test_mask_hides_undefined_bits() {
        let mut test = nop_test();
        // Claim the carry flag ends up set, then mask the carry flag out.
        test.final_regs.set(Register::Flags, 0xF003);
        assert!(matches!(run_8088(&test), Outcome::Failed(_)));

        test.final_masks.set(Register::Flags, 0xFFFE);
        assert_eq!(run_8088(&test), Outcome::Passed);
    }

    #[test]
    fn a_file_wide_mask_hides_undefined_bits() {
        let mut test = nop_test();
        test.final_regs.set(Register::Flags, 0xF003);

        let mut file_masks = RegisterValues::default();
        file_masks.set(Register::Flags, 0xFFFE);

        assert_eq!(
            run(&test, &file_masks, CpuModel::Intel8088),
            Outcome::Passed
        );
    }

    #[test]
    fn both_masks_apply_together() {
        let mut test = nop_test();
        // Carry and parity both wrong; one mask covers each.
        test.final_regs.set(Register::Flags, 0xF007);
        test.final_masks.set(Register::Flags, 0xFFFE);

        let mut file_masks = RegisterValues::default();
        file_masks.set(Register::Flags, 0xFFFB);

        assert_eq!(
            run(&test, &file_masks, CpuModel::Intel8088),
            Outcome::Passed
        );
    }

    #[test]
    fn an_unimplemented_instruction_is_skipped_not_failed() {
        let mut test = nop_test();
        // 0F was POP CS on the 8088 and means nothing on the 80186, a
        // model that still has gaps.
        test.initial_ram = vec![(0x10100, 0x0F)];

        assert_eq!(
            run(&test, &RegisterValues::default(), CpuModel::Intel80186),
            Outcome::Skipped(StepError::UnimplementedOpcode(0x0F))
        );
    }
}
