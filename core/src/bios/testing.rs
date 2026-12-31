//! What the tests of the video services share: a machine the BIOS has
//! set up, and a way to call interrupt 10h on it.

use super::{install, post, video};
use crate::cpu::{Cpu, CpuModel, Reg16};
use crate::io::Ports;
use crate::memory::Memory;

/// A machine's parts.
pub(super) type Machine = (Cpu, Memory, Ports);

/// A machine's parts just after the BIOS has set them up.
pub(super) fn set_up() -> Machine {
    let mut cpu = Cpu::new(CpuModel::Intel8088);
    let mut mem = Memory::new();
    let mut ports = Ports::new();
    install(&mut mem);
    post::power_on(&mut cpu, &mut mem, &mut ports);
    (cpu, mem, ports)
}

/// A machine in a video mode.
pub(super) fn in_mode(mode: u8) -> Machine {
    let mut machine = set_up();
    call(&mut machine, u16::from(mode), 0, 0, 0);
    machine
}

/// Calls a video function with the registers given and returns what
/// `AX`, `BX`, `CX` and `DX` hold afterward. The other registers are
/// left as the test has set them.
pub(super) fn call(machine: &mut Machine, ax: u16, bx: u16, cx: u16, dx: u16) -> [u16; 4] {
    let (cpu, mem, ports) = machine;
    cpu.regs.set16(Reg16::AX, ax);
    cpu.regs.set16(Reg16::BX, bx);
    cpu.regs.set16(Reg16::CX, cx);
    cpu.regs.set16(Reg16::DX, dx);
    video::video_service(cpu, mem, ports);
    [Reg16::AX, Reg16::BX, Reg16::CX, Reg16::DX].map(|reg| cpu.regs.get16(reg))
}

/// The dot of the picture at a place, as the adapter draws it now.
pub(super) fn shown(machine: &mut Machine, x: usize, y: usize) -> u32 {
    machine.2.draw_frame(&machine.1);
    let (width, _) = machine.2.frame_size();
    machine.2.framebuffer()[y * width + x]
}
