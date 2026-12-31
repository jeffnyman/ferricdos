//! Watching what a program asks the machine for.
//!
//! A DOS program gets everything it cannot do by itself through a
//! software interrupt: `INT 21h` for DOS, `INT 10h` for the screen,
//! `INT 16h` for the keyboard, `INT 33h` for a mouse, and so on. When
//! a program does not run, the first thing I want to know is which of
//! those it called and which the machine turned down.
//!
//! A [`Tracer`] finds out from the outside. It steps the machine one
//! instruction at a time, and before each step looks at the
//! instruction the processor is about to execute. If that is an `INT`
//! (opcode `CDh`, then the interrupt number), it notes the number and
//! what was in `AX`, which by convention holds the function wanted.
//! Nothing in the core knows it is being watched.
//!
//! For `INT 21h` the tracer also waits for the call to return, and
//! notes whether it failed. DOS reports failure in the carry flag with
//! an error code in `AX` (Ralf Brown's Interrupt List, `INT 21h`).
//!
//! Three things are not seen: an interrupt called from the ROM, which
//! is the machine's own business; one reached some other way than an
//! `INT` instruction, such as a far call to a saved vector; and
//! anything a program does through the ports.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use ferricdos::Emulator;
use ferricdos::cpu::{Flags, Reg8, Reg16, SegReg, StepError};
use ferricdos::memory::{Memory, physical_address};

/// The opcode of `INT` with an interrupt number after it.
const INT: u8 = 0xCD;

/// The segment the ROM is in.
const ROM: u16 = 0xF000;

/// The interrupt DOS functions are called through.
const DOS: u8 = 0x21;

/// The error code DOS gives for a function it does not have.
const INVALID_FUNCTION: u16 = 1;

/// How many of the latest calls are kept unless more are asked for.
pub const RECENT: usize = 16;

/// How many of the latest instructions are kept.
const TRAIL: usize = 24;

/// How many calls can be waited on at once. One that never returns,
/// such as the call that ends a program, is forgotten when this many
/// newer ones are waiting.
const WAITING: usize = 32;

/// The longest name read from a program's memory.
const NAME_LIMIT: u16 = 80;

/// One call a program made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The interrupt number.
    pub interrupt: u8,
    /// What `AX` held: by convention the function in `AH` and often a
    /// subfunction in `AL`.
    pub ax: u16,
    /// Where the `INT` instruction was.
    pub segment: u16,
    pub offset: u16,
    /// The file or directory a DOS function was given, for the
    /// functions that take one.
    pub name: Option<String>,
    /// How a DOS function came out, once it has returned: the error
    /// code if it failed.
    pub outcome: Option<Result<(), u16>>,
    /// Whether the interrupt's vector was zero, so that nothing was
    /// there to answer the call and the processor went off to the
    /// bottom of memory.
    pub unanswered: bool,
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04X}:{:04X}  INT {:02X}h AX={:04X}h",
            self.segment, self.offset, self.interrupt, self.ax
        )?;
        if let Some(name) = &self.name {
            write!(f, " \"{name}\"")?;
        }
        if let Some(Err(code)) = self.outcome {
            write!(f, "  failed, error {code:02X}h")?;
        }
        if self.unanswered {
            write!(f, "  nothing answers this interrupt")?;
        }
        Ok(())
    }
}

/// What became of every call to one function of one interrupt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    /// How many times it was called.
    pub times: u64,
    /// Every value `AL` held on the way in.
    pub subfunctions: BTreeSet<u8>,
    /// How many times it failed, for a DOS function.
    pub failed: u64,
    /// Every error code it failed with.
    pub errors: BTreeSet<u16>,
    /// Whether the interrupt's vector was zero for any of the calls,
    /// so that nothing was there to answer.
    pub unanswered: bool,
}

/// A DOS call that has not returned yet.
#[derive(Debug)]
struct Waiting {
    /// Which call, by its place in the count of all calls.
    number: u64,
    function: u8,
    /// Where the processor will be when it has returned.
    segment: u16,
    offset: u16,
    stack_segment: u16,
    stack_pointer: u16,
}

/// Keeps count of the software interrupts a program calls.
#[derive(Debug)]
pub struct Tracer {
    /// Calls by interrupt and function (`AH`).
    tally: BTreeMap<(u8, u8), Tally>,
    /// The latest calls, oldest first, each with its place in the
    /// count of all calls.
    recent: VecDeque<(u64, Call)>,
    /// How many of the latest calls to keep.
    keep: usize,
    waiting: Vec<Waiting>,
    /// How many calls have been seen.
    count: u64,
    /// Where the latest instructions were, oldest first, each with
    /// its first bytes.
    trail: VecDeque<Instruction>,
}

/// An instruction the processor executed: where it was, and its first
/// bytes. How many of the bytes belong to it is not worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instruction {
    pub segment: u16,
    pub offset: u16,
    pub bytes: [u8; 6],
}

impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04X}:{:04X} ", self.segment, self.offset)?;
        for byte in self.bytes {
            write!(f, " {byte:02X}")?;
        }
        Ok(())
    }
}

impl Default for Tracer {
    fn default() -> Tracer {
        Tracer::keeping(RECENT)
    }
}

impl Tracer {
    /// A tracer that has seen nothing.
    pub fn new() -> Tracer {
        Tracer::default()
    }

    /// A tracer that has seen nothing and will keep the latest
    /// `calls` calls to show, where [`new`](Self::new) keeps
    /// [`RECENT`].
    pub fn keeping(calls: usize) -> Tracer {
        Tracer {
            tally: BTreeMap::new(),
            recent: VecDeque::new(),
            keep: calls,
            waiting: Vec::new(),
            count: 0,
            trail: VecDeque::new(),
        }
    }

    /// Executes one instruction, as
    /// [`Emulator::step_instruction`] does, and notes it if it was a
    /// program calling an interrupt.
    pub fn step(&mut self, emu: &mut Emulator) -> Result<(), StepError> {
        let about_to = self.look(emu);
        self.follow(emu);
        emu.step_instruction()?;
        if let Some(call) = about_to {
            self.called(emu, call);
        }
        if !self.waiting.is_empty() {
            self.returned(emu);
        }
        Ok(())
    }

    /// Notes the instruction the processor is about to execute. A
    /// processor that stays where it is, halted or repeating a string
    /// instruction, is noted once.
    fn follow(&mut self, emu: &Emulator) {
        let cpu = emu.cpu();
        let segment = cpu.regs.seg(SegReg::CS);
        let offset = cpu.ip;
        if self
            .trail
            .back()
            .is_some_and(|last| last.segment == segment && last.offset == offset)
        {
            return;
        }
        let mut bytes = [0; 6];
        for (place, byte) in bytes.iter_mut().enumerate() {
            let at = physical_address(segment, offset.wrapping_add(place as u16));
            *byte = emu.mem().read_u8(at);
        }
        if self.trail.len() == TRAIL {
            self.trail.pop_front();
        }
        self.trail.push_back(Instruction {
            segment,
            offset,
            bytes,
        });
    }

    /// The call the processor is about to make, if the instruction in
    /// front of it is a program's `INT`.
    fn look(&self, emu: &Emulator) -> Option<Call> {
        let cpu = emu.cpu();
        let mem = emu.mem();
        let segment = cpu.regs.seg(SegReg::CS);
        if segment == ROM || mem.read_u8(physical_address(segment, cpu.ip)) != INT {
            return None;
        }
        let interrupt = mem.read_u8(physical_address(segment, cpu.ip.wrapping_add(1)));
        let ax = cpu.regs.get16(Reg16::AX);
        // The interrupt vectors are four bytes each from the bottom of
        // memory: an offset and then a segment.
        let vector = u32::from(interrupt) * 4;
        let name = (interrupt == DOS && takes_a_name(cpu.regs.get8(Reg8::AH)))
            .then(|| read_name(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX)));
        Some(Call {
            interrupt,
            ax,
            segment,
            offset: cpu.ip,
            name,
            outcome: None,
            unanswered: mem.read_u16(vector) == 0 && mem.read_u16(vector + 2) == 0,
        })
    }

    /// Notes a call, if the step that was just taken made it.
    ///
    /// The processor may have done something else with the step: taken
    /// a hardware interrupt, or stayed halted. It made the call if it
    /// left the address after the `INT` on the stack.
    fn called(&mut self, emu: &Emulator, call: Call) {
        let cpu = emu.cpu();
        let mem = emu.mem();
        let stack_segment = cpu.regs.seg(SegReg::SS);
        let stack_pointer = cpu.regs.get16(Reg16::SP);
        let after = call.offset.wrapping_add(2);
        let top = |offset: u16| {
            mem.read_u16(physical_address(
                stack_segment,
                stack_pointer.wrapping_add(offset),
            ))
        };
        if top(0) != after || top(2) != call.segment {
            return;
        }

        let [al, function] = call.ax.to_le_bytes();
        let tally = self.tally.entry((call.interrupt, function)).or_default();
        tally.times += 1;
        tally.subfunctions.insert(al);
        tally.unanswered |= call.unanswered;

        if call.interrupt == DOS {
            if self.waiting.len() == WAITING {
                self.waiting.remove(0);
            }
            self.waiting.push(Waiting {
                number: self.count,
                function,
                segment: call.segment,
                offset: after,
                stack_segment,
                // The interrupt pushed three words, and returning
                // takes them off again.
                stack_pointer: stack_pointer.wrapping_add(6),
            });
        }
        if self.recent.len() >= self.keep {
            self.recent.pop_front();
        }
        if self.keep > 0 {
            self.recent.push_back((self.count, call));
        }
        self.count += 1;
    }

    /// Notes how a DOS call came out, if the processor is back where
    /// one was made from.
    fn returned(&mut self, emu: &Emulator) {
        let cpu = emu.cpu();
        let found = self.waiting.iter().rposition(|waiting| {
            waiting.segment == cpu.regs.seg(SegReg::CS)
                && waiting.offset == cpu.ip
                && waiting.stack_segment == cpu.regs.seg(SegReg::SS)
                && waiting.stack_pointer == cpu.regs.get16(Reg16::SP)
        });
        let Some(found) = found else {
            return;
        };
        // Whatever was called after it and has not returned never
        // will.
        let waiting = self.waiting.drain(found..).next().expect("it was found");

        let ax = cpu.regs.get16(Reg16::AX);
        let outcome = if failed(waiting.function, cpu.flags.contains(Flags::CF), ax) {
            Err(ax)
        } else {
            Ok(())
        };
        if let Err(code) = outcome {
            let tally = self.tally.entry((DOS, waiting.function)).or_default();
            tally.failed += 1;
            tally.errors.insert(code);
        }
        if let Some((_, call)) = self
            .recent
            .iter_mut()
            .find(|(number, _)| *number == waiting.number)
        {
            call.outcome = Some(outcome);
        }
    }

    /// Every function that was called, by interrupt and then function
    /// (`AH`), with what became of the calls to it.
    pub fn tally(&self) -> impl Iterator<Item = (u8, u8, &Tally)> {
        self.tally
            .iter()
            .map(|(&(interrupt, function), tally)| (interrupt, function, tally))
    }

    /// The latest calls, oldest first.
    pub fn recent(&self) -> impl Iterator<Item = &Call> {
        self.recent.iter().map(|(_, call)| call)
    }

    /// The latest instructions the processor executed, oldest first.
    pub fn trail(&self) -> impl Iterator<Item = &Instruction> {
        self.trail.iter()
    }

    /// How many calls were seen in all.
    pub fn count(&self) -> u64 {
        self.count
    }
}

/// Whether a DOS function takes the name of a file or directory at
/// `DS:DX`.
fn takes_a_name(function: u8) -> bool {
    matches!(
        function,
        0x39..=0x3D | 0x41 | 0x43 | 0x4B | 0x4E | 0x56 | 0x5A | 0x5B
    )
}

/// The name at an address: the bytes up to a zero, with anything that
/// is not plain text shown as a question mark.
fn read_name(mem: &Memory, segment: u16, offset: u16) -> String {
    (0..NAME_LIMIT)
        .map(|place| mem.read_u8(physical_address(segment, offset.wrapping_add(place))))
        .take_while(|&byte| byte != 0)
        .map(|byte| match byte {
            0x20..=0x7E => char::from(byte),
            _ => '?',
        })
        .collect()
}

/// Whether a DOS function that came back with these flags and this in
/// `AX` failed.
///
/// The functions DOS 2 added, from 39h up, report failure in the carry
/// flag, all but a handful. The older ones do not touch the flags, so
/// a set carry there is whatever the program left in it, with one
/// exception: this machine answers a function it does not have with
/// the carry set and error 1, and no older function that works leaves
/// 0001h in `AX`.
fn failed(function: u8, carry: bool, ax: u16) -> bool {
    if !carry {
        return false;
    }
    match function {
        0x00..=0x38 => ax == INVALID_FUNCTION,
        // These leave the carry flag alone on a real DOS.
        0x4C | 0x4D | 0x50..=0x55 | 0x59 | 0x62 | 0x64 => ax == INVALID_FUNCTION,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferricdos::Config;
    use ferricdos::host::{DateTime, FixedClock, Host, MemoryDrive};

    /// A machine that is about to run a `.COM` program.
    fn machine(program: &[u8]) -> Emulator {
        let mut drive = MemoryDrive::new();
        drive.insert("TEST.COM", program).unwrap();
        drive.insert("README.TXT", b"hello").unwrap();
        let mut host = Host::new(Box::new(FixedClock(DateTime::EARLIEST)));
        host.mount('C', Box::new(drive)).unwrap();
        let mut emu = Emulator::with_host(Config::default(), host);
        emu.step_frame().unwrap();
        emu.run_program("TEST.COM", "").unwrap();
        emu
    }

    /// Runs a `.COM` program under a tracer until it ends.
    fn trace(program: &[u8]) -> Tracer {
        let mut emu = machine(program);
        let mut tracer = Tracer::new();
        for _ in 0..1_000_000 {
            if emu.exit_code().is_some() {
                return tracer;
            }
            tracer.step(&mut emu).unwrap();
        }
        panic!("the program did not end");
    }

    #[test]
    fn calls_are_counted_by_interrupt_and_function() {
        // MOV AH, 0Fh / INT 10h, then MOV AX, 3000h / INT 21h twice,
        // then MOV AX, 4C00h / INT 21h.
        let tracer = trace(&[
            0xB4, 0x0F, 0xCD, 0x10, 0xB8, 0x00, 0x30, 0xCD, 0x21, 0xB8, 0x00, 0x30, 0xCD, 0x21,
            0xB8, 0x00, 0x4C, 0xCD, 0x21,
        ]);
        let tally: Vec<_> = tracer
            .tally()
            .map(|(interrupt, function, tally)| (interrupt, function, tally.times))
            .collect();
        assert_eq!(tally, [(0x10, 0x0F, 1), (0x21, 0x30, 2), (0x21, 0x4C, 1)]);
        assert_eq!(tracer.count(), 4);
    }

    #[test]
    fn a_function_dos_does_not_have_is_seen_to_fail() {
        // MOV AH, 0Fh / INT 21h (open with a file control block),
        // then MOV AX, 4C00h / INT 21h.
        let tracer = trace(&[0xB4, 0x0F, 0xCD, 0x21, 0xB8, 0x00, 0x4C, 0xCD, 0x21]);
        let (_, _, tally) = tracer.tally().next().unwrap();
        assert_eq!(tally.times, 1);
        assert_eq!(tally.failed, 1);
        assert_eq!(tally.errors, BTreeSet::from([1]));
    }

    #[test]
    fn a_function_that_works_is_not_seen_to_fail() {
        // STC / MOV AH, 30h / INT 21h: the carry the program set
        // itself comes back, and means nothing.
        let tracer = trace(&[0xF9, 0xB4, 0x30, 0xCD, 0x21, 0xB8, 0x00, 0x4C, 0xCD, 0x21]);
        let (_, _, tally) = tracer.tally().next().unwrap();
        assert_eq!(tally.failed, 0);
        let first = tracer.recent().next().unwrap();
        assert_eq!(first.outcome, Some(Ok(())));
    }

    /// MOV DX, 010Dh / MOV AX, 3D00h / INT 21h / MOV AX, 4C00h /
    /// INT 21h, and then a name.
    fn opens(name: &[u8]) -> Vec<u8> {
        let mut program = vec![
            0xBA, 0x0D, 0x01, 0xB8, 0x00, 0x3D, 0xCD, 0x21, 0xB8, 0x00, 0x4C, 0xCD,
        ];
        program.push(0x21);
        program.extend_from_slice(name);
        program.push(0);
        program
    }

    #[test]
    fn a_file_that_is_not_there_is_named() {
        let tracer = trace(&opens(b"MISSING.DAT"));
        let call = tracer.recent().next().unwrap();
        assert_eq!(call.name.as_deref(), Some("MISSING.DAT"));
        assert_eq!(call.outcome, Some(Err(2)));
        assert_eq!(
            call.to_string(),
            format!(
                "{:04X}:0106  INT 21h AX=3D00h \"MISSING.DAT\"  failed, error 02h",
                call.segment
            )
        );
        let (_, _, tally) = tracer.tally().next().unwrap();
        assert_eq!(tally.errors, BTreeSet::from([2]));
    }

    #[test]
    fn a_file_that_is_there_opens() {
        let tracer = trace(&opens(b"README.TXT"));
        let call = tracer.recent().next().unwrap();
        assert_eq!(call.outcome, Some(Ok(())));
        assert!(call.to_string().ends_with("AX=3D00h \"README.TXT\""));
    }

    #[test]
    fn the_call_that_ends_the_program_never_returns() {
        let tracer = trace(&[0xB8, 0x00, 0x4C, 0xCD, 0x21]);
        let call = tracer.recent().next().unwrap();
        assert_eq!((call.interrupt, call.ax), (0x21, 0x4C00));
        assert_eq!(call.outcome, None);
    }

    #[test]
    fn only_the_latest_calls_are_kept() {
        // MOV CX, 40 / MOV AH, 0Bh / INT 21h / LOOP back to the MOV,
        // then MOV AX, 4C00h / INT 21h.
        let tracer = trace(&[
            0xB9, 0x28, 0x00, 0xB4, 0x0B, 0xCD, 0x21, 0xE2, 0xFA, 0xB8, 0x00, 0x4C, 0xCD, 0x21,
        ]);
        assert_eq!(tracer.count(), 41);
        assert_eq!(tracer.recent().count(), RECENT);
        assert_eq!(tracer.recent().last().unwrap().ax, 0x4C00);
    }

    #[test]
    fn an_interrupt_nothing_answers_is_pointed_out() {
        // MOV AX, 0 / INT 60h, one of the interrupts left for
        // programs to use, which nothing has claimed. The vector is
        // zero, so the processor goes to the bottom of memory and the
        // program never ends; a few steps are enough to see the call.
        let mut emu = machine(&[0xB8, 0x00, 0x00, 0xCD, 0x60]);
        let mut tracer = Tracer::new();
        while tracer.count() == 0 {
            tracer.step(&mut emu).unwrap();
        }
        let call = tracer.recent().next().unwrap();
        assert!(call.unanswered);
        assert!(call.to_string().ends_with("nothing answers this interrupt"));
        let (interrupt, _, tally) = tracer.tally().next().unwrap();
        assert_eq!(interrupt, 0x60);
        assert!(tally.unanswered);
    }

    #[test]
    fn an_interrupt_that_is_answered_is_not_pointed_out() {
        let tracer = trace(&[0xB8, 0x00, 0x4C, 0xCD, 0x21]);
        assert!(!tracer.recent().next().unwrap().unanswered);
        assert!(!tracer.tally().next().unwrap().2.unanswered);
    }

    #[test]
    fn the_latest_instructions_are_kept() {
        // NOP / NOP / MOV AX, 4C00h / INT 21h.
        let tracer = trace(&[0x90, 0x90, 0xB8, 0x00, 0x4C, 0xCD, 0x21]);
        let trail: Vec<_> = tracer.trail().collect();
        // The last three are the program's own, and what follows the
        // INT is the ROM's.
        let own: Vec<_> = trail
            .iter()
            .filter(|instruction| instruction.segment != ROM)
            .collect();
        let offsets: Vec<u16> = own.iter().map(|instruction| instruction.offset).collect();
        assert_eq!(offsets, [0x0100, 0x0101, 0x0102, 0x0105]);
        assert_eq!(own[2].bytes[..3], [0xB8, 0x00, 0x4C]);
        assert!(own[3].to_string().ends_with(":0105  CD 21 00 00 00 00"));
        assert!(trail.len() <= TRAIL);
    }

    #[test]
    fn the_values_of_al_are_kept() {
        // MOV AX, 3300h / INT 21h, then MOV AX, 3301h / INT 21h,
        // then MOV AX, 4C00h / INT 21h.
        let tracer = trace(&[
            0xB8, 0x00, 0x33, 0xCD, 0x21, 0xB8, 0x01, 0x33, 0xCD, 0x21, 0xB8, 0x00, 0x4C, 0xCD,
            0x21,
        ]);
        let (_, function, tally) = tracer.tally().next().unwrap();
        assert_eq!(function, 0x33);
        assert_eq!(tally.subfunctions, BTreeSet::from([0, 1]));
    }
}
