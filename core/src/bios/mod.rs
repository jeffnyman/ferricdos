//! The BIOS: the software built into the machine.
//!
//! A PC comes with a program in ROM called the Basic Input/Output System.
//! It does two jobs. At power-on it sets the hardware up: the interrupt
//! controller, the timer, the keyboard, and the tables in low memory that
//! everything else relies on. After that it stays around as a library.
//! A program that wants a key from the keyboard or a character on the
//! screen does not touch the hardware. It raises a software interrupt,
//! and the BIOS does the work.
//!
//! FerricDOS does not run IBM's BIOS, or anyone's. What a program can
//! see of a BIOS is its interface: which interrupt to raise, what to put
//! in which register, what comes back, and what the data area in low
//! memory holds. That interface is built here from the BIOS sections of
//! IBM's Technical Reference for the Personal Computer XT and from Ralf
//! Brown's Interrupt List.
//!
//! The services themselves are written in Rust, not in 8088 code, and
//! work on the processor and memory from outside. What makes that fit
//! into a real machine is a small ROM, described in [`rom`], with a real
//! entry point for every service. Interrupt vectors point at those entry
//! points like they would at any routine. When the processor arrives at
//! one, the emulator runs the Rust service for it in place of the
//! instruction there, and the processor carries on with the real code
//! that follows, which is usually just a return.
//!
//! Nothing the BIOS remembers is kept on the Rust side. As on a real PC
//! it all lives in the BIOS data area, in the machine's own memory,
//! where programs expect to find it.

mod data_area;
mod post;
mod rom;

pub(crate) use rom::{SEGMENT, install};

use crate::cpu::Cpu;
use crate::io::Ports;
use crate::memory::Memory;

/// A piece of the BIOS that runs as Rust code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Service {
    /// Setting the machine up after power-on or a reset.
    PowerOn,
}

/// The service whose entry point is at an offset into the BIOS's
/// segment, if there is one there.
pub(crate) fn service_at(offset: u16) -> Option<Service> {
    match offset {
        rom::POWER_ON => Some(Service::PowerOn),
        _ => None,
    }
}

/// Runs a service against the machine.
///
/// The caller moves the processor past the entry point afterward.
pub(crate) fn run(service: Service, cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    match service {
        Service::PowerOn => post::power_on(cpu, mem, ports),
    }
}
