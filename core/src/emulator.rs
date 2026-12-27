//! The emulator: one complete machine.

use crate::bios;
use crate::cpu::{Cpu, CpuModel, SegReg, StepError};
use crate::io::Ports;
use crate::memory::Memory;

/// What software a machine has built in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Firmware {
    /// The FerricDOS BIOS, in ROM at the top of memory. It sets the
    /// hardware up when the machine starts and answers the BIOS
    /// interrupts afterward. This is what a PC has, and what a program
    /// written for one expects.
    #[default]
    Bios,
    /// Nothing. All of memory is RAM, holding zeros, and the hardware
    /// is as it is at power-on. Whoever builds the machine loads what
    /// it should run. This is for testing the processor and the
    /// hardware by themselves.
    None,
}

/// How to build an [`Emulator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Which processor the machine has.
    pub cpu_model: CpuModel,
    /// What software the machine has built in.
    pub firmware: Firmware,
    /// What one step of the processor costs, in cycles: an instruction,
    /// an interrupt being accepted, or a halted processor waiting.
    ///
    /// A cycle is one period of the processor's clock, which on a PC
    /// runs at 4.77 MHz. FerricDOS does not model how long each
    /// instruction takes on a real processor, so every step is charged
    /// the same. The default of 12 is a rough average for the 8088.
    /// A lower number makes the processor faster against the machine's
    /// timer and a higher one makes it slower.
    ///
    /// Zero is treated as one, since a step has to take some time.
    pub cycles_per_step: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cpu_model: CpuModel::default(),
            firmware: Firmware::default(),
            cycles_per_step: 12,
        }
    }
}

/// One emulated machine.
///
/// Everything the machine consists of lives inside this struct. Nothing is
/// global, so any number of emulators can exist side by side without
/// affecting one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emulator {
    cpu: Cpu,
    mem: Memory,
    ports: Ports,
    firmware: Firmware,
    cycles: u64,
    cycles_per_step: u64,
}

impl Emulator {
    /// Builds a machine with its processor reset and its memory zeroed.
    ///
    /// With [`Firmware::Bios`], the BIOS ROM is in place at the top of
    /// memory, and that is all. Nothing has been set up yet. As on a
    /// real PC, that happens when the machine runs: the processor
    /// starts at the reset address, which leads into the BIOS.
    pub fn new(config: Config) -> Self {
        let mut mem = Memory::new();
        if config.firmware == Firmware::Bios {
            bios::install(&mut mem);
        }

        Self {
            cpu: Cpu::new(config.cpu_model),
            mem,
            ports: Ports::new(),
            firmware: config.firmware,
            cycles: 0,
            cycles_per_step: config.cycles_per_step.max(1),
        }
    }

    /// Resets the processor, as the reset button on a PC would.
    ///
    /// Memory keeps its contents, as it does on real hardware. The cycle
    /// count carries on too, since a reset does not turn time back. The
    /// interrupt controller is not touched either: the chip has no reset
    /// input, and starts over only when a program sets it up again.
    ///
    /// With a BIOS, that program is the BIOS. The processor starts over
    /// at the reset address, and the BIOS sets the machine up again as
    /// it did at power-on.
    pub fn reset(&mut self) {
        self.cpu.reset();
    }

    /// Executes one instruction.
    ///
    /// If the processor accepts an interrupt request instead, entering the
    /// interrupt routine is the whole step. If the processor is halted and
    /// no interrupt wakes it, nothing happens.
    ///
    /// Either way the step takes time, and the rest of the machine moves
    /// forward by that much: the timer counts, and may raise an interrupt
    /// for the next step to find.
    ///
    /// When the processor has arrived at the entry point of a BIOS
    /// service, the service runs in place of an instruction, and that
    /// is the whole step.
    ///
    /// If the instruction cannot be executed, this returns an error and
    /// leaves the machine exactly as it was.
    pub fn step_instruction(&mut self) -> Result<(), StepError> {
        if !self.run_bios_service() {
            self.cpu.step_instruction(&mut self.mem, &mut self.ports)?;
        }
        self.cycles += self.cycles_per_step;
        self.ports.advance(self.cycles_per_step);
        Ok(())
    }

    /// Runs a BIOS service if the processor is at the entry point of
    /// one, and moves the processor past it. Returns whether it did.
    ///
    /// An entry point is a one-byte instruction in the BIOS ROM that
    /// does nothing, so stepping past it by hand leaves the processor
    /// where executing it would have. That is done before the service
    /// runs, because a service may send the processor somewhere else,
    /// and wherever that is has to return to the code after the entry
    /// point.
    fn run_bios_service(&mut self) -> bool {
        if self.firmware != Firmware::Bios
            || self.cpu.is_halted()
            || self.cpu.regs.seg(SegReg::CS) != bios::SEGMENT
        {
            return false;
        }
        let Some(service) = bios::service_at(self.cpu.ip) else {
            return false;
        };

        self.cpu.ip = self.cpu.ip.wrapping_add(1);
        bios::run(service, &mut self.cpu, &mut self.mem, &mut self.ports);
        true
    }

    /// Runs the machine for at least `budget` cycles and returns how many
    /// it ran for.
    ///
    /// This is how a frontend drives the machine: it decides how much
    /// emulated time should pass, asks for that many cycles, and gets
    /// control back when they are spent. The machine never runs on its
    /// own. A cycle is one period of the processor's 4.77 MHz clock, so
    /// 4,772,727 of them are a second.
    ///
    /// An instruction is never cut short, so the last one may carry the
    /// machine past the budget. The return value says by how much, and a
    /// frontend that wants a steady pace takes the extra off its next
    /// request. A budget of zero runs nothing.
    ///
    /// Time passes for a halted processor as well, so a machine waiting
    /// for an interrupt uses up its budget and returns.
    ///
    /// If an instruction cannot be executed, the machine stops in front of
    /// it and this returns the error. [`cycles`](Self::cycles) still
    /// counts whatever ran before that.
    pub fn step_cycles(&mut self, budget: u64) -> Result<u64, StepError> {
        let start = self.cycles;
        while self.cycles - start < budget {
            self.step_instruction()?;
        }
        Ok(self.cycles - start)
    }

    /// Reports that a key on the keyboard went down or came up.
    ///
    /// `scan_code` is the key's number in the PC XT's scan code set, 1
    /// to 127: 1 is Esc, 1Eh is A, 39h is the space bar. A frontend
    /// translates whatever its own system calls a key into that number.
    ///
    /// The keyboard does not repeat a held key by itself. To repeat
    /// one, report it pressed again without a release in between.
    ///
    /// Nothing reaches the program right away. The keyboard keeps the
    /// byte until the machine runs and is ready to take it, and holds
    /// up to sixteen. A program has to have released the keyboard's
    /// clock through port 61h before anything comes across at all.
    pub fn key_event(&mut self, scan_code: u8, pressed: bool) {
        self.ports.key_event(scan_code, pressed);
    }

    /// How many cycles the machine has run for since it was built.
    pub fn cycles(&self) -> u64 {
        self.cycles
    }

    /// The processor.
    pub fn cpu(&self) -> &Cpu {
        &self.cpu
    }

    /// The processor, for changing its state.
    pub fn cpu_mut(&mut self) -> &mut Cpu {
        &mut self.cpu
    }

    /// The machine's memory.
    pub fn mem(&self) -> &Memory {
        &self.mem
    }

    /// The machine's memory, for changing its contents.
    pub fn mem_mut(&mut self) -> &mut Memory {
        &mut self.mem
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{Flags, Reg16};
    use crate::io::IoBus;

    /// A machine with no BIOS: empty memory and untouched hardware,
    /// for tests that put their own code at the reset address.
    fn bare() -> Config {
        Config {
            firmware: Firmware::None,
            ..Config::default()
        }
    }

    #[test]
    fn a_new_machine_is_reset_with_empty_memory() {
        let emu = Emulator::new(bare());
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xFFFF);
        assert_eq!(emu.cpu().ip, 0);
        assert_eq!(emu.mem().read_u8(0xFFFF0), 0);
    }

    #[test]
    fn the_configured_processor_model_is_used() {
        let emu = Emulator::new(Config {
            cpu_model: CpuModel::Intel80186,
            ..bare()
        });
        assert_eq!(emu.cpu().model(), CpuModel::Intel80186);
    }

    #[test]
    fn reset_restores_the_processor_but_keeps_memory() {
        let mut emu = Emulator::new(bare());
        emu.cpu_mut().regs.set16(Reg16::AX, 0x1234);
        emu.cpu_mut().ip = 0x0100;
        emu.mem_mut().write_u8(0x00500, 0x99);

        emu.reset();

        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 0);
        assert_eq!(emu.cpu().ip, 0);
        assert_eq!(emu.mem().read_u8(0x00500), 0x99);
    }

    #[test]
    fn stepping_executes_the_instruction_at_the_instruction_pointer() {
        let mut emu = Emulator::new(bare());
        // The processor resets to FFFF:0000, which is address FFFF0.
        emu.mem_mut().write_u8(0xFFFF0, 0x90);

        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().ip, 1);
    }

    #[test]
    fn an_interrupt_request_reaches_the_processor() {
        let mut emu = Emulator::new(bare());
        // Interrupt 10 leads to 2000:0010.
        emu.mem_mut().write_u16(0x00028, 0x0010);
        emu.mem_mut().write_u16(0x0002A, 0x2000);
        emu.cpu_mut().flags = Flags::IF;
        set_up_interrupt_controller(&mut emu);
        emu.ports.pic_mut().set_line(2, true);

        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0x2000);
        assert_eq!(emu.cpu().ip, 0x0010);
    }

    #[test]
    fn a_program_can_mask_and_end_interrupts_through_the_ports() {
        // MOV AL, 04h / OUT 21h, AL masks line 2. Then MOV AL, 00h /
        // OUT 21h, AL unmasks it again.
        let mut emu = machine_running(&[0xB0, 0x04, 0xE6, 0x21, 0xB0, 0x00, 0xE6, 0x21]);
        // Interrupt 10 leads to 2000:0010, which holds MOV AL, 20h /
        // OUT 20h, AL: the end-of-interrupt command.
        emu.mem_mut().write_u16(0x00028, 0x0010);
        emu.mem_mut().write_u16(0x0002A, 0x2000);
        emu.mem_mut().load(0x20010, &[0xB0, 0x20, 0xE6, 0x20]);
        emu.cpu_mut().flags = Flags::IF;
        set_up_interrupt_controller(&mut emu);

        // Mask the line, and a request on it has to wait.
        assert_eq!(emu.step_cycles(2), Ok(2));
        emu.ports.pic_mut().set_line(2, true);
        assert_eq!(emu.step_cycles(2), Ok(2));
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xFFFF);

        // Unmasked, it is taken before the next instruction.
        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0x2000);

        // Until the routine ends the interrupt, a second request on the
        // same line is held back, even with interrupts enabled.
        emu.ports.pic_mut().set_line(2, false);
        emu.ports.pic_mut().set_line(2, true);
        emu.cpu_mut().flags = Flags::IF;
        assert_eq!(emu.step_cycles(2), Ok(2));
        assert_eq!(emu.cpu().ip, 0x0014);

        // After that it goes through.
        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().ip, 0x0010);
    }

    #[test]
    fn the_processor_reaches_the_ports_through_the_machine() {
        let mut emu = Emulator::new(bare());
        // IN AL, 80h (E4 80) at the reset address.
        emu.mem_mut().write_u8(0xFFFF0, 0xE4);
        emu.mem_mut().write_u8(0xFFFF1, 0x80);
        emu.cpu_mut().regs.set16(Reg16::AX, 0x1200);

        assert_eq!(emu.step_instruction(), Ok(()));
        // Nothing is at that port, so it reads as all ones.
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 0x12FF);
    }

    /// Sets the interrupt controller up as a PC's BIOS does, so that
    /// request line 0, the timer's, leads to interrupt 8, and line 1,
    /// the keyboard's, to interrupt 9. Line 2 has nothing wired to it,
    /// so the tests here raise it by hand, and it leads to interrupt 10.
    fn set_up_interrupt_controller(emu: &mut Emulator) {
        emu.ports.write_u8(0x20, 0x13);
        emu.ports.write_u8(0x21, 0x08);
        emu.ports.write_u8(0x21, 0x09);
    }

    /// A machine about to run `code` at the reset address. Each step
    /// costs one cycle, so that a test can count steps in cycles.
    fn machine_running(code: &[u8]) -> Emulator {
        let mut emu = Emulator::new(Config {
            cycles_per_step: 1,
            ..bare()
        });
        emu.mem_mut().load(0xFFFF0, code);
        emu
    }

    #[test]
    fn step_cycles_runs_until_the_budget_is_spent() {
        // INC AX (40), eight times over.
        let mut emu = machine_running(&[0x40; 8]);

        assert_eq!(emu.step_cycles(5), Ok(5));
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 5);
        assert_eq!(emu.cycles(), 5);

        // The count carries on from one call to the next.
        assert_eq!(emu.step_cycles(3), Ok(3));
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 8);
        assert_eq!(emu.cycles(), 8);
    }

    #[test]
    fn a_budget_of_zero_runs_nothing() {
        let mut emu = machine_running(&[0x40]);
        let before = emu.clone();

        assert_eq!(emu.step_cycles(0), Ok(0));
        assert_eq!(emu, before);
    }

    #[test]
    fn single_steps_are_counted_as_cycles_too() {
        let mut emu = machine_running(&[0x90, 0x90]);

        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cycles(), 2);
    }

    #[test]
    fn a_halted_processor_still_uses_up_its_budget() {
        // HLT (F4), with nothing to wake it.
        let mut emu = machine_running(&[0xF4]);

        assert_eq!(emu.step_cycles(100), Ok(100));
        assert_eq!(emu.cpu().ip, 1);
        assert_eq!(emu.cycles(), 100);
    }

    #[test]
    fn an_interrupt_wakes_a_halted_processor_partway_through_a_run() {
        // HLT at the reset address, and interrupt 10 leading to INC AX
        // instructions at 2000:0010.
        let mut emu = machine_running(&[0xF4]);
        emu.mem_mut().write_u16(0x00028, 0x0010);
        emu.mem_mut().write_u16(0x0002A, 0x2000);
        emu.mem_mut().load(0x20010, &[0x40; 4]);
        emu.cpu_mut().flags = Flags::IF;

        set_up_interrupt_controller(&mut emu);

        assert_eq!(emu.step_cycles(3), Ok(3));
        emu.ports.pic_mut().set_line(2, true);
        // One cycle to accept the interrupt, then two instructions.
        assert_eq!(emu.step_cycles(3), Ok(3));
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 2);
    }

    #[test]
    fn step_cycles_stops_in_front_of_an_instruction_it_cannot_execute() {
        // Two NOPs, then 0F, which the 80186 does not define.
        let mut emu = Emulator::new(Config {
            cpu_model: CpuModel::Intel80186,
            cycles_per_step: 1,
            ..bare()
        });
        emu.mem_mut().load(0xFFFF0, &[0x90, 0x90, 0x0F]);

        assert_eq!(
            emu.step_cycles(10),
            Err(StepError::UnimplementedOpcode(0x0F))
        );
        assert_eq!(emu.cpu().ip, 2);
        // The two that ran are counted. The one that did not is not.
        assert_eq!(emu.cycles(), 2);
    }

    #[test]
    fn reset_does_not_turn_the_cycle_count_back() {
        let mut emu = machine_running(&[0x90; 4]);
        assert_eq!(emu.step_cycles(4), Ok(4));

        emu.reset();

        assert_eq!(emu.cycles(), 4);
    }

    #[test]
    fn a_step_costs_twelve_cycles_unless_configured_otherwise() {
        let mut emu = Emulator::new(bare());
        emu.mem_mut().load(0xFFFF0, &[0x90; 4]);

        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cycles(), 12);
    }

    #[test]
    fn the_last_step_of_a_run_can_go_past_the_budget() {
        let mut emu = Emulator::new(bare());
        emu.mem_mut().load(0xFFFF0, &[0x90; 4]);

        // Twelve cycles is one step. One cycle more needs a second
        // step, and steps are not cut short.
        assert_eq!(emu.step_cycles(13), Ok(24));
        assert_eq!(emu.cpu().ip, 2);
        assert_eq!(emu.cycles(), 24);
    }

    #[test]
    fn a_step_cost_of_zero_is_treated_as_one() {
        let mut emu = Emulator::new(Config {
            cycles_per_step: 0,
            ..bare()
        });
        emu.mem_mut().load(0xFFFF0, &[0x90; 4]);

        assert_eq!(emu.step_cycles(3), Ok(3));
        assert_eq!(emu.cpu().ip, 3);
    }

    #[test]
    fn the_timer_interrupts_a_running_program() {
        // The program sets counter 0 of the timer to mode 2 with a count
        // of 250, then spins:
        //   MOV AL, 34h / OUT 43h, AL
        //   MOV AL, 250 / OUT 40h, AL
        //   MOV AL, 0   / OUT 40h, AL
        //   JMP $
        let mut emu = Emulator::new(bare());
        emu.mem_mut().load(
            0xFFFF0,
            &[
                0xB0, 0x34, 0xE6, 0x43, 0xB0, 0xFA, 0xE6, 0x40, 0xB0, 0x00, 0xE6, 0x40, 0xEB, 0xFE,
            ],
        );
        // Interrupt 8 leads to 2000:0010, which counts the tick in BX
        // and ends the interrupt:
        //   INC BX / MOV AL, 20h / OUT 20h, AL / IRET
        emu.mem_mut().write_u16(0x00020, 0x0010);
        emu.mem_mut().write_u16(0x00022, 0x2000);
        emu.mem_mut()
            .load(0x20010, &[0x43, 0xB0, 0x20, 0xE6, 0x20, 0xCF]);
        emu.cpu_mut().regs.set_seg(SegReg::SS, 0x3000);
        emu.cpu_mut().regs.set16(Reg16::SP, 0x0100);
        emu.cpu_mut().flags = Flags::IF;
        set_up_interrupt_controller(&mut emu);

        // A period is 250 timer pulses, which is 1,000 cycles. Setting
        // the mode raises the output, which makes one request of its
        // own before the periodic ones begin.
        emu.step_cycles(100_000).unwrap();

        let ticks = emu.cpu().regs.get16(Reg16::BX);
        assert!((99..=101).contains(&ticks), "{ticks} ticks");
        // The program is back in its loop, with the stack as it was.
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn a_program_reads_keys_through_the_keyboard_interrupt() {
        // The program releases the keyboard's clock, then spins:
        //   MOV AL, 40h / OUT 61h, AL
        //   JMP $
        let mut emu = Emulator::new(bare());
        emu.mem_mut()
            .load(0xFFFF0, &[0xB0, 0x40, 0xE6, 0x61, 0xEB, 0xFE]);
        // Interrupt 9 leads to 2000:0010, which stores the scan code
        // where BX points, clears it, and ends the interrupt:
        //   IN AL, 60h / MOV [BX], AL / INC BX
        //   MOV AL, C0h / OUT 61h, AL
        //   MOV AL, 40h / OUT 61h, AL
        //   MOV AL, 20h / OUT 20h, AL
        //   IRET
        emu.mem_mut().write_u16(0x00024, 0x0010);
        emu.mem_mut().write_u16(0x00026, 0x2000);
        emu.mem_mut().load(
            0x20010,
            &[
                0xE4, 0x60, 0x88, 0x07, 0x43, 0xB0, 0xC0, 0xE6, 0x61, 0xB0, 0x40, 0xE6, 0x61, 0xB0,
                0x20, 0xE6, 0x20, 0xCF,
            ],
        );
        emu.cpu_mut().regs.set_seg(SegReg::SS, 0x3000);
        emu.cpu_mut().regs.set16(Reg16::SP, 0x0100);
        emu.cpu_mut().regs.set16(Reg16::BX, 0x0500);
        emu.cpu_mut().flags = Flags::IF;
        set_up_interrupt_controller(&mut emu);

        // Releasing the clock resets the keyboard, which answers AAh.
        emu.step_cycles(1_000).unwrap();
        // Then the A key goes down and comes back up.
        emu.key_event(0x1E, true);
        emu.key_event(0x1E, false);
        emu.step_cycles(1_000).unwrap();

        assert_eq!(emu.mem().read_u8(0x00500), 0xAA);
        assert_eq!(emu.mem().read_u8(0x00501), 0x1E);
        assert_eq!(emu.mem().read_u8(0x00502), 0x9E);
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 0x0503);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn a_key_pressed_before_the_program_listens_is_not_delivered() {
        // JMP $, with the keyboard's clock never released.
        let mut emu = machine_running(&[0xEB, 0xFE]);
        emu.cpu_mut().flags = Flags::IF;
        set_up_interrupt_controller(&mut emu);

        emu.key_event(0x1E, true);
        emu.step_cycles(100).unwrap();

        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xFFFF);
    }

    #[test]
    fn the_same_machine_run_twice_ends_in_the_same_state() {
        let run = || {
            let mut emu = Emulator::new(bare());
            emu.mem_mut()
                .load(0xFFFF0, &[0xB0, 0x14, 0xE6, 0x43, 0xB0, 0x07, 0xE6, 0x40]);
            emu.mem_mut().load(0xFFFF8, &[0x40, 0xEB, 0xFD]);
            emu.step_cycles(50_000).unwrap();
            emu
        };

        assert_eq!(run(), run());
    }

    /// A machine with the BIOS, run just far enough for the BIOS to
    /// have set it up: the jump at the reset address, then the setup.
    fn started() -> Emulator {
        let mut emu = Emulator::new(Config::default());
        emu.step_instruction().unwrap();
        emu.step_instruction().unwrap();
        emu
    }

    /// The same, with the timer's interrupt masked afterward, for
    /// tests that count steps and want no tick arriving among them.
    fn started_without_ticks() -> Emulator {
        let mut emu = started();
        emu.ports.write_u8(0x21, 0xFF);
        emu
    }

    /// The BIOS's count of timer ticks since midnight.
    fn tick_count(emu: &Emulator) -> u32 {
        u32::from(emu.mem().read_u16(0x0046C)) | u32::from(emu.mem().read_u16(0x0046E)) << 16
    }

    #[test]
    fn the_bios_counts_timer_ticks_while_the_machine_idles() {
        let mut emu = Emulator::new(Config::default());

        // A tick is 65,536 pulses of the timer, which is 262,144
        // cycles. Starting the timer makes one tick at once, and three
        // more come due in a million cycles.
        emu.step_cycles(1_000_000).unwrap();

        assert_eq!(tick_count(&emu), 4);
        // Between ticks the machine is back in its idle loop, with
        // nothing left on the stack but the call to interrupt 19h.
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().ip, 0xE002);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x00FA);
    }

    #[test]
    fn a_program_sets_the_time_and_reads_it_back_as_it_moves_on() {
        let mut emu = started();
        // The program sets the count to 0001:0000, then spins:
        //   MOV AH, 1 / MOV CX, 1 / XOR DX, DX / INT 1Ah
        //   JMP $
        run_from_ram(
            &mut emu,
            &[
                0xB4, 0x01, 0xB9, 0x01, 0x00, 0x31, 0xD2, 0xCD, 0x1A, 0xEB, 0xFE,
            ],
        );
        emu.step_cycles(1_000_000).unwrap();

        // Then it asks: MOV AH, 0 / INT 1Ah
        run_from_ram(&mut emu, &[0xB4, 0x00, 0xCD, 0x1A, 0xEB, 0xFE]);
        emu.step_cycles(120).unwrap();

        // Three ticks came due after the count was set.
        assert_eq!(emu.cpu().regs.get16(Reg16::CX), 0x0001);
        assert_eq!(emu.cpu().regs.get16(Reg16::DX), 0x0003);
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 0x0000);
    }

    /// What the BIOS's keyboard buffer holds, oldest key first,
    /// assuming it has not wrapped around.
    fn typed(emu: &Emulator) -> Vec<u16> {
        let head = u32::from(emu.mem().read_u16(0x0041A));
        let tail = u32::from(emu.mem().read_u16(0x0041C));
        (head..tail)
            .step_by(2)
            .map(|offset| emu.mem().read_u16(0x00400 + offset))
            .collect()
    }

    #[test]
    fn keys_typed_at_an_idle_machine_collect_in_the_bios_buffer() {
        let mut emu = Emulator::new(Config::default());
        emu.step_cycles(10_000).unwrap();

        // Shift-H, then i.
        for (scan_code, pressed) in [
            (0x2A, true),
            (0x23, true),
            (0x23, false),
            (0x2A, false),
            (0x17, true),
            (0x17, false),
        ] {
            emu.key_event(scan_code, pressed);
        }
        emu.step_cycles(10_000).unwrap();

        assert_eq!(typed(&emu), [0x2348, 0x1769]);
        // Every interrupt was ended, and the machine is idle again.
        assert_eq!(emu.ports.read_u8(0x20), 0x00);
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x00FA);
    }

    #[test]
    fn a_program_waits_in_the_bios_until_a_key_is_typed() {
        let mut emu = started();
        // MOV AH, 0 / INT 16h / MOV BX, AX / JMP $
        run_from_ram(&mut emu, &[0xB4, 0x00, 0xCD, 0x16, 0x89, 0xC3, 0xEB, 0xFE]);

        // With nothing typed the program is stuck inside the BIOS,
        // halted between interrupts, however long it runs. Timer ticks
        // come and go without ending the wait.
        emu.step_cycles(600_000).unwrap();
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xF000);
        assert_eq!(emu.cpu().ip, 0xE832);
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 0);

        emu.key_event(0x1E, true);
        emu.key_event(0x1E, false);
        emu.step_cycles(1_000).unwrap();

        // The call returned with the key, which is no longer waiting.
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0x1000);
        assert_eq!(emu.cpu().ip, 6);
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 0x1E61);
        assert_eq!(typed(&emu), []);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
        assert!(emu.cpu().flags.contains(Flags::IF));
    }

    #[test]
    fn a_program_can_check_for_a_key_without_waiting() {
        let mut emu = started();
        // The program asks until a key is ready, then stops:
        //   again: MOV AH, 1 / INT 16h / JZ again
        //   MOV BX, AX / JMP $
        run_from_ram(
            &mut emu,
            &[0xB4, 0x01, 0xCD, 0x16, 0x74, 0xFA, 0x89, 0xC3, 0xEB, 0xFE],
        );

        // Asking never halts the processor: it is the program's own
        // loop that keeps going round.
        emu.step_cycles(1_000).unwrap();
        assert!(!emu.cpu().is_halted());
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 0);

        emu.key_event(0x39, true);
        emu.step_cycles(1_000).unwrap();

        assert_eq!(emu.cpu().ip, 8);
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 0x3920);
        // The key was looked at, not taken.
        assert_eq!(typed(&emu), [0x3920]);
    }

    #[test]
    fn ctrl_break_calls_a_programs_routine_for_interrupt_1b() {
        let mut emu = started();
        // The program points interrupt 1Bh at its own routine, then
        // spins:
        //   MOV WORD PTR [006Ch], 0020h / MOV WORD PTR [006Eh], 1000h
        //   JMP $
        run_from_ram(
            &mut emu,
            &[
                0xC7, 0x06, 0x6C, 0x00, 0x20, 0x00, 0xC7, 0x06, 0x6E, 0x00, 0x00, 0x10, 0xEB, 0xFE,
            ],
        );
        // The routine at 1000:0020 counts in BX: INC BX / IRET
        emu.mem_mut().load(0x10020, &[0x43, 0xCF]);
        emu.step_cycles(1_000).unwrap();

        emu.key_event(0x1D, true);
        emu.key_event(0x46, true);
        emu.step_cycles(1_000).unwrap();

        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 1);
        assert_eq!(emu.mem().read_u8(0x00471), 0x80);
        // The keyboard routine finished after the program's returned:
        // the interrupt is ended and the program is back in its loop.
        assert_eq!(emu.ports.read_u8(0x20), 0x00);
        emu.ports.write_u8(0x20, 0x0B);
        assert_eq!(emu.ports.read_u8(0x20), 0x00);
        assert_eq!(emu.cpu().ip, 12);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn each_tick_calls_interrupt_1c_for_a_program_to_use() {
        let mut emu = started();
        // The program points interrupt 1Ch at its own routine, then
        // spins:
        //   MOV WORD PTR [0070h], 0020h / MOV WORD PTR [0072h], 1000h
        //   JMP $
        run_from_ram(
            &mut emu,
            &[
                0xC7, 0x06, 0x70, 0x00, 0x20, 0x00, 0xC7, 0x06, 0x72, 0x00, 0x00, 0x10, 0xEB, 0xFE,
            ],
        );
        // The routine at 1000:0020 counts in BX: INC BX / IRET
        emu.mem_mut().load(0x10020, &[0x43, 0xCF]);

        emu.step_cycles(1_000_000).unwrap();

        // The tick made by starting the timer is taken before the
        // program has set its vector, so the program sees one fewer
        // than the BIOS counts.
        assert_eq!(tick_count(&emu), 4);
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 3);
        // The program is back in its loop with its registers as they
        // were, AX included.
        assert_eq!(emu.cpu().ip, 12);
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 0);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    /// Points a started machine at `code`, placed at 1000:0000.
    fn run_from_ram(emu: &mut Emulator, code: &[u8]) {
        emu.mem_mut().load(0x10000, code);
        emu.cpu_mut().regs.set_seg(SegReg::CS, 0x1000);
        emu.cpu_mut().ip = 0;
    }

    #[test]
    fn a_machine_with_no_firmware_is_all_ram() {
        let mut emu = Emulator::new(bare());

        assert_eq!(emu.mem().read_u8(0xFFFF0), 0);
        emu.mem_mut().write_u8(0xFFFF0, 0x90);
        assert_eq!(emu.mem().read_u8(0xFFFF0), 0x90);
    }

    #[test]
    fn a_machine_has_the_bios_unless_configured_otherwise() {
        let emu = Emulator::new(Config::default());

        // The far jump at the reset address, and the model byte.
        assert_eq!(emu.mem().read_u8(0xFFFF0), 0xEA);
        assert_eq!(emu.mem().read_u8(0xFFFFE), 0xFE);
        // Nothing is set up until the machine runs.
        assert_eq!(emu.mem().read_u16(0x00413), 0);
    }

    #[test]
    fn the_reset_address_leads_into_the_bios_which_sets_the_machine_up() {
        let mut emu = Emulator::new(Config::default());

        // The far jump lands on the entry point.
        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xF000);
        assert_eq!(emu.cpu().ip, 0xE05B);
        assert_eq!(emu.mem().read_u16(0x00413), 0);

        // The setup is one step, and the processor moves past it.
        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().ip, 0xE05C);
        assert_eq!(emu.mem().read_u16(0x00413), 640);
        assert_eq!(emu.cycles(), 24);
    }

    #[test]
    fn with_nothing_to_start_the_bios_waits_for_interrupts() {
        let mut emu = Emulator::new(Config::default());

        emu.step_cycles(10_000).unwrap();

        // Halted in the idle loop, with interrupts enabled, having got
        // there through interrupt 19h.
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xF000);
        assert_eq!(emu.cpu().ip, 0xE002);
        assert!(emu.cpu().flags.contains(Flags::IF));
        assert_eq!(emu.cpu().regs.seg(SegReg::SS), 0x0030);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x00FA);
    }

    #[test]
    fn a_program_cannot_write_to_the_bios() {
        let mut emu = started_without_ticks();
        // MOV AX, F000h / MOV DS, AX / MOV BYTE PTR [FFFEh], 00h
        run_from_ram(
            &mut emu,
            &[0xB8, 0x00, 0xF0, 0x8E, 0xD8, 0xC6, 0x06, 0xFE, 0xFF, 0x00],
        );

        emu.step_cycles(36).unwrap();

        assert_eq!(emu.cpu().ip, 10);
        assert_eq!(emu.mem().read_u8(0xFFFFE), 0xFE);
    }

    #[test]
    fn an_unhandled_interrupt_returns_to_the_program() {
        let mut emu = started_without_ticks();
        // INT 1Ch / INC AX
        run_from_ram(&mut emu, &[0xCD, 0x1C, 0x40]);

        // The interrupt, the return, and the instruction after.
        emu.step_cycles(36).unwrap();

        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0x1000);
        assert_eq!(emu.cpu().ip, 3);
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 1);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn a_program_asks_the_bios_what_the_machine_has() {
        let mut emu = started_without_ticks();
        // INT 12h / MOV BX, AX / INT 11h
        run_from_ram(&mut emu, &[0xCD, 0x12, 0x89, 0xC3, 0xCD, 0x11]);

        // Each call is the interrupt, the service, and the return.
        emu.step_cycles(7 * 12).unwrap();

        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0x1000);
        assert_eq!(emu.cpu().ip, 6);
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 640);
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 0x002C);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn a_service_that_fails_returns_with_the_carry_flag_set() {
        let mut emu = started_without_ticks();
        // CLC / MOV AH, 88h / INT 15h
        run_from_ram(&mut emu, &[0xF8, 0xB4, 0x88, 0xCD, 0x15]);

        emu.step_cycles(5 * 12).unwrap();

        assert_eq!(emu.cpu().ip, 5);
        assert_eq!(emu.cpu().regs.get16(Reg16::AX) >> 8, 0x86);
        assert!(emu.cpu().flags.contains(Flags::CF));
        // Interrupts are enabled again, as they were before the call.
        assert!(emu.cpu().flags.contains(Flags::IF));
    }

    #[test]
    fn a_program_can_take_over_a_service_and_pass_calls_on() {
        let mut emu = started_without_ticks();
        // The program points interrupt 12h at its own routine, then
        // calls it:
        //   MOV WORD PTR [0048h], 0020h / MOV WORD PTR [004Ah], 1000h
        //   INT 12h
        //   JMP $
        run_from_ram(
            &mut emu,
            &[
                0xC7, 0x06, 0x48, 0x00, 0x20, 0x00, 0xC7, 0x06, 0x4A, 0x00, 0x00, 0x10, 0xCD, 0x12,
                0xEB, 0xFE,
            ],
        );
        // The routine at 1000:0020 calls the BIOS the way a program
        // that saved the old vector would, then takes 4 KB off:
        //   PUSHF / CALL F000:F841
        //   SUB AX, 4
        //   IRET
        emu.mem_mut().load(
            0x10020,
            &[0x9C, 0x9A, 0x41, 0xF8, 0x00, 0xF0, 0x2D, 0x04, 0x00, 0xCF],
        );

        emu.step_cycles(12 * 12).unwrap();

        assert_eq!(emu.cpu().ip, 14);
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 636);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn a_halted_processor_at_an_entry_point_does_not_run_the_service() {
        let mut emu = started_without_ticks();
        emu.mem_mut().write_u16(0x00413, 0);
        // HLT, placed so that the byte after it is the power-on entry.
        emu.mem_mut().load(0xFE05A, &[0xF4]);
        emu.cpu_mut().regs.set_seg(SegReg::CS, 0xF000);
        emu.cpu_mut().ip = 0xE05A;
        emu.cpu_mut().flags = Flags::empty();

        emu.step_cycles(120).unwrap();

        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().ip, 0xE05B);
        assert_eq!(emu.mem().read_u16(0x00413), 0);
    }

    #[test]
    fn a_reset_has_the_bios_set_the_machine_up_again() {
        let mut emu = started_without_ticks();
        emu.mem_mut().write_u16(0x00413, 0x1234);
        emu.mem_mut().write_u16(0x21 * 4, 0x5678);
        emu.ports.write_u8(0x21, 0x00);

        emu.reset();
        emu.step_cycles(24).unwrap();

        assert_eq!(emu.mem().read_u16(0x00413), 640);
        assert_eq!(emu.mem().read_u16(0x21 * 4), 0);
        assert_eq!(emu.ports.read_u8(0x21), 0xFC);
    }

    #[test]
    fn the_same_machine_started_twice_ends_in_the_same_state() {
        let run = || {
            let mut emu = Emulator::new(Config::default());
            emu.step_cycles(50_000).unwrap();
            emu
        };

        assert_eq!(run(), run());
    }

    #[test]
    fn two_machines_do_not_share_state() {
        let mut first = Emulator::new(bare());
        let second = Emulator::new(bare());

        first.cpu_mut().regs.set16(Reg16::BX, 0xFFFF);
        first.mem_mut().write_u8(0x00010, 0x42);

        assert_eq!(second.cpu().regs.get16(Reg16::BX), 0);
        assert_eq!(second.mem().read_u8(0x00010), 0);
    }
}
