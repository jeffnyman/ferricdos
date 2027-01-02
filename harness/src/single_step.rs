//! Runs recorded single-instruction tests against the processor.
//!
//! Each test gives a machine state and the state a real processor was in
//! after executing from it. Running one means loading the first state,
//! executing one instruction, and comparing against the second.

use std::collections::BTreeMap;

use ferricdos::cpu::{Cpu, CpuModel, Flags, Reg16, SegReg, StepError};
use ferricdos::io::{InterruptLine, IoBus, UNCONNECTED};
use ferricdos::memory::Memory;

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

/// Ports with nothing on them, and nothing asking for an interrupt.
/// The tests were recorded on a processor by itself, where every port
/// reads as all ones.
struct NothingConnected;

impl IoBus for NothingConnected {
    fn read_u8(&mut self, _port: u16) -> u8 {
        UNCONNECTED
    }

    fn write_u8(&mut self, _port: u16, _value: u8) {}
}

impl InterruptLine for NothingConnected {
    fn interrupt_pending(&self) -> bool {
        false
    }

    fn acknowledge(&mut self) -> u8 {
        UNCONNECTED
    }
}

/// A processor and its memory and nothing else, to run tests on one
/// after another.
///
/// The suites have over a million tests, and building memory afresh
/// for each would take most of the time. So the bench keeps its
/// memory, and after a test it clears the bytes the test named. A
/// test that wrote somewhere it should not have leaves that behind
/// for the next one, which is a reason to start a new bench now and
/// then. The suite runner starts one for each file.
pub struct Bench {
    model: CpuModel,
    mem: Memory,
}

impl Bench {
    /// A bench for one kind of processor, with as much memory as that
    /// processor can reach.
    pub fn new(model: CpuModel) -> Bench {
        let mem = match model {
            CpuModel::Intel8088 | CpuModel::Intel80186 => Memory::new(),
            // The tests for the 80286 were recorded with all of its
            // address lines working, and they use memory past the
            // first megabyte.
            CpuModel::Intel80286 => {
                let mut mem = Memory::with_megabytes(16);
                mem.set_line_20(true);
                mem
            }
        };
        Bench { model, mem }
    }

    /// Runs one test.
    ///
    /// `file_masks` are the masks that apply to every test in the file
    /// the test came from. A mask clears the bits of a register that the
    /// real processor leaves undefined, so that those bits are not
    /// compared.
    pub fn run(&mut self, test: &Test, file_masks: &RegisterValues) -> Outcome {
        let outcome = self.check(test, file_masks);
        for &(address, _) in test.initial_ram.iter().chain(&test.final_ram) {
            self.mem.write_u8(address, 0);
        }
        outcome
    }

    fn check(&mut self, test: &Test, file_masks: &RegisterValues) -> Outcome {
        let mut emu = Machine {
            cpu: Cpu::new(self.model),
            mem: &mut self.mem,
        };
        let ends_with_halt = self.model == CpuModel::Intel80286;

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
        compare(&mut emu, test, file_masks, ends_with_halt)
    }
}

/// The processor under test and the bench's memory, for as long as
/// one test takes.
struct Machine<'a> {
    cpu: Cpu,
    mem: &'a mut Memory,
}

impl Machine<'_> {
    fn cpu(&self) -> &Cpu {
        &self.cpu
    }

    fn cpu_mut(&mut self) -> &mut Cpu {
        &mut self.cpu
    }

    fn mem(&self) -> &Memory {
        self.mem
    }

    fn mem_mut(&mut self) -> &mut Memory {
        self.mem
    }

    fn step_instruction(&mut self) -> Result<(), StepError> {
        self.cpu.step_instruction(self.mem, &mut NothingConnected)
    }
}

/// Runs one test on a bench of its own.
pub fn run(test: &Test, file_masks: &RegisterValues, model: CpuModel) -> Outcome {
    Bench::new(model).run(test, file_masks)
}

/// Compares the machine after a test's instruction with what the
/// test recorded.
fn compare(
    emu: &mut Machine<'_>,
    test: &Test,
    file_masks: &RegisterValues,
    ends_with_halt: bool,
) -> Outcome {
    // From the 80286 on, the suites follow every instruction with a
    // HLT, put wherever the instruction leaves the processor, and
    // record the state after it. The HLT is not always in the memory
    // the test lists, so it is stepped over here by hand: all it does
    // is move IP one byte on. An instruction that is itself a HLT has
    // none after it.
    if ends_with_halt && !emu.cpu().is_halted() {
        let ip = emu.cpu().ip.wrapping_add(1);
        emu.cpu_mut().ip = ip;
    }

    let mut differences = Vec::new();
    let flags_mask = file_masks.get(Register::Flags).unwrap_or(0xFFFF)
        & test.final_masks.get(Register::Flags).unwrap_or(0xFFFF);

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

    // An exception pushes the flags, and the flags the instruction
    // leaves undefined are undefined in that copy as well.
    let [low_mask, high_mask] = flags_mask.to_le_bytes();
    let pushed_flags = test.exception.map(|exception| exception.flags_address);

    for (address, expected) in expected_ram {
        let actual = emu.mem().read_u8(address);
        let mask = match pushed_flags {
            Some(flags) if address == flags => low_mask,
            Some(flags) if address == flags.wrapping_add(1) => high_mask,
            _ => 0xFF,
        };
        if expected & mask != actual & mask {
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
        Register::Flags => cpu.flags_image(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moo::Exception;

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

    /// The `nop` test as the 80286 suite would have it: the flags'
    /// top bits clear, and the state recorded after a HLT that
    /// follows the instruction.
    fn nop_test_80286() -> Test {
        let mut test = nop_test();
        test.initial_regs.set(Register::Flags, 0x0002);
        test.final_regs.set(Register::Ip, 0x0102);
        test
    }

    fn run_80286(test: &Test) -> Outcome {
        run(test, &RegisterValues::default(), CpuModel::Intel80286)
    }

    #[test]
    fn an_80286_test_ends_one_byte_on_for_the_halt_that_follows() {
        assert_eq!(run_80286(&nop_test_80286()), Outcome::Passed);
    }

    #[test]
    fn an_80286_test_of_a_halt_has_no_second_halt() {
        let mut test = nop_test_80286();
        test.initial_ram = vec![(0x10100, 0xF4)];
        test.final_regs.set(Register::Ip, 0x0101);

        assert_eq!(run_80286(&test), Outcome::Passed);
    }

    #[test]
    fn an_80286_test_can_use_memory_above_a_megabyte() {
        // MOV [0010h], AL with DS = FFFFh writes to 100000h.
        let mut test = nop_test_80286();
        test.initial_ram = vec![(0x10100, 0xA2), (0x10101, 0x10), (0x10102, 0x00)];
        test.initial_regs.set(Register::Ds, 0xFFFF);
        test.initial_regs.set(Register::Ax, 0x0042);
        test.final_regs.set(Register::Ip, 0x0104);
        test.final_ram = vec![(0x100000, 0x42), (0x000000, 0x00)];

        assert_eq!(run_80286(&test), Outcome::Passed);
    }

    /// A test of `AAM 0`, which ends in a divide error with the
    /// interrupt's routine at `2000:0300` and the stack at
    /// `3000:0100`. `pushed` is what the test says the low byte of
    /// the pushed flags is.
    fn divide_error_test(pushed: u8) -> Test {
        let mut test = nop_test_80286();
        test.initial_ram = vec![
            (0x10100, 0xD4),
            (0x10101, 0x00),
            (0x00000, 0x00),
            (0x00001, 0x03),
            (0x00002, 0x00),
            (0x00003, 0x20),
        ];
        test.initial_regs.set(Register::Ss, 0x3000);
        test.initial_regs.set(Register::Sp, 0x0100);
        test.initial_regs.set(Register::Ax, 0x009A);
        test.final_regs.set(Register::Cs, 0x2000);
        test.final_regs.set(Register::Ip, 0x0301);
        test.final_regs.set(Register::Sp, 0x00FA);
        test.final_regs.set(Register::Flags, 0x0006);
        test.final_ram = vec![
            (0x300FE, pushed),
            (0x300FF, 0x00),
            (0x300FC, 0x00),
            (0x300FD, 0x10),
            (0x300FA, 0x00),
            (0x300FB, 0x01),
        ];
        test.exception = Some(Exception {
            number: 0,
            flags_address: 0x300FE,
        });
        test
    }

    #[test]
    fn the_flags_an_exception_pushed_are_compared() {
        assert_eq!(run_80286(&divide_error_test(0x06)), Outcome::Passed);
        assert!(matches!(
            run_80286(&divide_error_test(0x86)),
            Outcome::Failed(_)
        ));
    }

    #[test]
    fn a_mask_hides_undefined_bits_of_the_flags_an_exception_pushed() {
        // The test disagrees about the sign flag, in the register and
        // in the copy on the stack, and the mask says not to look.
        let mut test = divide_error_test(0x86);
        test.final_regs.set(Register::Flags, 0x0086);
        assert!(matches!(run_80286(&test), Outcome::Failed(_)));

        test.final_masks.set(Register::Flags, 0xFF7F);
        assert_eq!(run_80286(&test), Outcome::Passed);
    }

    #[test]
    fn a_bench_forgets_one_test_before_the_next() {
        let mut bench = Bench::new(CpuModel::Intel80286);
        let masks = RegisterValues::default();
        assert_eq!(bench.run(&divide_error_test(0x06), &masks), Outcome::Passed);

        // The nop test expects nothing of the first test's memory,
        // but a test that lists a byte expects to find it as listed.
        let mut test = nop_test_80286();
        test.final_ram = vec![(0x300FD, 0x00), (0x00001, 0x00)];
        assert_eq!(bench.run(&test, &masks), Outcome::Passed);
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
