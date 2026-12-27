//! The time of day.
//!
//! An XT has no clock chip. What it has is the timer's first counter,
//! which the BIOS sets to interrupt 18.2 times a second, and a routine
//! that adds one to a count in the BIOS data area each time it does.
//! That count of ticks since midnight is the only time the machine
//! knows. The operating system asks for the date and time when it
//! starts, sets the count from the answer, and works the time out from
//! the count from then on.
//!
//! This follows the descriptions of interrupts 8 and 1Ah in IBM's
//! Technical Reference for the Personal Computer XT and in Ralf Brown's
//! Interrupt List.
//!
//! One thing the real routine does is left out. It also counts down to
//! switching off the diskette drive's motor, and there is no diskette
//! drive.

use super::data_area;
use crate::cpu::{Cpu, Reg8, Reg16};
use crate::memory::Memory;

/// How many ticks there are in 24 hours. The timer divides its clock
/// of 1,193,182 Hz by 65,536, which gives 18.2065 ticks a second, and
/// IBM's BIOS takes a day of those to be this many.
pub(super) const TICKS_PER_DAY: u32 = 0x0018_00B0;

/// Interrupt 8: counts one tick of the timer.
///
/// When the count reaches a full day it starts again from zero, and
/// the midnight flag is set for the operating system to notice.
///
/// This is only the part of the routine that touches the data area.
/// Calling interrupt 1Ch and ending the interrupt are done by real
/// code in the ROM after this returns.
pub(super) fn tick(mem: &mut Memory) {
    let mut count = tick_count(mem).wrapping_add(1);
    if count >= TICKS_PER_DAY {
        count = 0;
        mem.write_u8(data_area::address(data_area::MIDNIGHT_FLAG), 1);
    }
    set_tick_count(mem, count);
}

/// Interrupt 1Ah: reads or sets the time of day, as `AH` asks.
///
/// - `AH` = 0 reads the tick count into `CX` (the high word) and `DX`
///   (the low word). `AL` is nonzero if midnight has passed since the
///   last time anyone asked, and asking clears that.
/// - `AH` = 1 sets the tick count from `CX` and `DX`, and clears the
///   midnight flag.
///
/// Anything else belongs to the clock chip of later machines. An XT
/// has none, and returns with every register as it was.
pub(super) fn time_of_day(cpu: &mut Cpu, mem: &mut Memory) {
    let midnight_flag = data_area::address(data_area::MIDNIGHT_FLAG);

    match cpu.regs.get8(Reg8::AH) {
        0 => {
            let count = tick_count(mem);
            cpu.regs.set16(Reg16::CX, (count >> 16) as u16);
            cpu.regs.set16(Reg16::DX, count as u16);
            cpu.regs.set8(Reg8::AL, mem.read_u8(midnight_flag));
            mem.write_u8(midnight_flag, 0);
        }
        1 => {
            let high = u32::from(cpu.regs.get16(Reg16::CX));
            let low = u32::from(cpu.regs.get16(Reg16::DX));
            set_tick_count(mem, high << 16 | low);
            mem.write_u8(midnight_flag, 0);
        }
        _ => {}
    }
}

/// Reads the 32-bit tick count, which is stored low word first.
pub(super) fn tick_count(mem: &Memory) -> u32 {
    let low = mem.read_u16(data_area::address(data_area::TICK_COUNT));
    let high = mem.read_u16(data_area::address(data_area::TICK_COUNT + 2));
    u32::from(high) << 16 | u32::from(low)
}

/// Whether midnight has passed since this was last asked.
pub(super) fn take_midnight(mem: &mut Memory) -> bool {
    let flag = data_area::address(data_area::MIDNIGHT_FLAG);
    let passed = mem.read_u8(flag) != 0;
    mem.write_u8(flag, 0);
    passed
}

/// Writes the 32-bit tick count.
pub(super) fn set_tick_count(mem: &mut Memory, count: u32) {
    mem.write_u16(data_area::address(data_area::TICK_COUNT), count as u16);
    mem.write_u16(
        data_area::address(data_area::TICK_COUNT + 2),
        (count >> 16) as u16,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// A processor asking for function `ah` of interrupt 1Ah.
    fn asking_for(ah: u8) -> Cpu {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set8(Reg8::AH, ah);
        cpu
    }

    #[test]
    fn function_0_reads_the_count_into_cx_and_dx() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0x0012_3456);
        let mut cpu = asking_for(0);
        cpu.regs.set8(Reg8::AL, 0x77);

        time_of_day(&mut cpu, &mut mem);

        assert_eq!(cpu.regs.get16(Reg16::CX), 0x0012);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x3456);
        // Midnight has not passed.
        assert_eq!(cpu.regs.get8(Reg8::AL), 0);
    }

    #[test]
    fn function_0_reports_midnight_once_and_clears_the_flag() {
        let mut mem = Memory::new();
        mem.write_u8(0x00470, 1);

        let mut cpu = asking_for(0);
        time_of_day(&mut cpu, &mut mem);
        assert_eq!(cpu.regs.get8(Reg8::AL), 1);
        assert_eq!(mem.read_u8(0x00470), 0);

        let mut cpu = asking_for(0);
        time_of_day(&mut cpu, &mut mem);
        assert_eq!(cpu.regs.get8(Reg8::AL), 0);
    }

    #[test]
    fn function_1_sets_the_count_and_clears_the_midnight_flag() {
        let mut mem = Memory::new();
        mem.write_u8(0x00470, 1);
        let mut cpu = asking_for(1);
        cpu.regs.set16(Reg16::CX, 0x000C);
        cpu.regs.set16(Reg16::DX, 0x0058);

        time_of_day(&mut cpu, &mut mem);

        assert_eq!(tick_count(&mem), 0x000C_0058);
        assert_eq!(mem.read_u8(0x00470), 0);
        // Setting the time gives nothing back.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0100);
    }

    #[test]
    fn the_clock_chip_functions_change_nothing() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0x0001_0002);
        mem.write_u8(0x00470, 1);
        let mut cpu = asking_for(2);
        cpu.regs.set16(Reg16::CX, 0x1111);
        cpu.regs.set16(Reg16::DX, 0x2222);
        let before = cpu.clone();

        time_of_day(&mut cpu, &mut mem);

        assert_eq!(cpu, before);
        assert_eq!(tick_count(&mem), 0x0001_0002);
        assert_eq!(mem.read_u8(0x00470), 1);
    }

    #[test]
    fn a_tick_adds_one_to_the_count() {
        let mut mem = Memory::new();

        tick(&mut mem);
        tick(&mut mem);

        assert_eq!(mem.read_u16(0x0046C), 2);
        assert_eq!(mem.read_u16(0x0046E), 0);
        assert_eq!(mem.read_u8(0x00470), 0);
    }

    #[test]
    fn the_count_carries_from_the_low_word_into_the_high_word() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0x0001_FFFF);

        tick(&mut mem);

        assert_eq!(mem.read_u16(0x0046C), 0x0000);
        assert_eq!(mem.read_u16(0x0046E), 0x0002);
    }

    #[test]
    fn the_last_tick_of_the_day_starts_the_count_over_and_sets_the_flag() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0x0018_00AE);

        // One tick short of a day: nothing special yet.
        tick(&mut mem);
        assert_eq!(tick_count(&mem), 0x0018_00AF);
        assert_eq!(mem.read_u8(0x00470), 0);

        tick(&mut mem);
        assert_eq!(tick_count(&mem), 0);
        assert_eq!(mem.read_u8(0x00470), 1);
    }

    #[test]
    fn a_count_a_program_set_past_a_day_starts_over_on_the_next_tick() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0xFFFF_FFFF);

        tick(&mut mem);

        assert_eq!(tick_count(&mem), 0);
        assert_eq!(mem.read_u8(0x00470), 0);
    }
}
