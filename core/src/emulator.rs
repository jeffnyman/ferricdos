//! The emulator: one complete machine.

use crate::bios;
use crate::cpu::{Cpu, CpuModel, SegReg, StepError};
use crate::dos::{self, Dos};
use crate::host::{DosError, Host};
use crate::io::Ports;
use crate::memory::{MOST_EXTENDED_KILOBYTES, Memory};
use crate::mouse::{self, Mouse, MouseButton};
use crate::rtc::Rtc;

/// What software a machine has built in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Firmware {
    /// The FerricDOS BIOS and, on top of it, DOS. The BIOS sets the
    /// hardware up when the machine starts and then hands over to DOS,
    /// which runs the program it is given with
    /// [`Emulator::run_program`]. This is what a DOS program expects.
    #[default]
    Dos,
    /// The FerricDOS BIOS alone, in ROM at the top of memory. It sets
    /// the hardware up when the machine starts and answers the BIOS
    /// interrupts afterward. With no operating system to start, it
    /// then waits. This is a PC with no disk in it.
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
    /// Whether DOS has the ANSI console driver, which on a PC is
    /// `ANSI.SYS`. With it, a program can move the cursor and change
    /// colors by printing escape sequences, and many programs expect
    /// to. Without it, DOS prints such a sequence as it would any
    /// other characters.
    ///
    /// It is on by default. The one difference it makes to a program
    /// that never prints a sequence is that text printed through DOS
    /// is gray on black, where a DOS without the driver leaves the
    /// colors on the screen as they were.
    pub ansi: bool,
    /// How many samples of sound the machine makes for each channel
    /// in a second of its own time. See
    /// [`drain_audio`](Emulator::drain_audio).
    ///
    /// The default is 48,000. A frontend should ask for the rate its
    /// sound device runs at, so that nothing has to be converted on
    /// the way. Zero makes a machine with no sound, which costs a
    /// little less to run.
    pub sample_rate: u32,
    /// Whether the machine has a mouse and the driver for one, which
    /// on a PC is `MOUSE.COM`. The driver comes with DOS here, so a
    /// machine with no DOS has no mouse whatever this says.
    ///
    /// It is on by default. A program that finds a mouse may show a
    /// cursor for it, and still works from the keyboard. A few
    /// programs will not run without one.
    pub mouse: bool,
    /// How much memory the machine has above the first megabyte, in
    /// kilobytes. IBM called this extended memory. Only a machine
    /// with an 80286 can have any, since the older processors have
    /// no way to address it, and for them this is ignored.
    ///
    /// The default is 15,360, which with the first megabyte makes
    /// the sixteen megabytes an 80286 can reach. That is also the
    /// most there can be, and a larger number is taken as that.
    ///
    /// A machine with an 80286 has the gate on address line 20 that
    /// a PC AT has, even with no extended memory. The gate starts
    /// closed, so a program sees memory wrap at one megabyte as it
    /// does on a PC until it opens the gate.
    pub extended_memory_kb: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cpu_model: CpuModel::default(),
            firmware: Firmware::default(),
            cycles_per_step: 12,
            ansi: true,
            sample_rate: 48_000,
            mouse: true,
            extended_memory_kb: MOST_EXTENDED_KILOBYTES,
        }
    }
}

/// One emulated machine.
///
/// Everything the machine consists of lives inside this struct. Nothing is
/// global, so any number of emulators can exist side by side without
/// affecting one another.
///
/// The one thing a machine reaches outside itself for is its [`Host`]:
/// the drives and the clock it was built with.
#[derive(Debug)]
pub struct Emulator {
    cpu: Cpu,
    mem: Memory,
    ports: Ports,
    dos: Dos,
    /// The mouse driver, if the machine has a mouse.
    mouse: Option<Mouse>,
    host: Host,
    firmware: Firmware,
    cycles: u64,
    cycles_per_step: u64,
}

impl Emulator {
    /// Builds a machine with its processor reset and its memory zeroed.
    ///
    /// The machine has no drives, and its clock is stopped at the start
    /// of 1980. [`with_host`](Self::with_host) builds one that has
    /// both.
    ///
    /// With a BIOS, the ROM is in place at the top of memory, and that
    /// is all. Nothing has been set up yet. As on a real PC, that
    /// happens when the machine runs: the processor starts at the reset
    /// address, which leads into the BIOS.
    pub fn new(config: Config) -> Self {
        Self::with_host(config, Host::default())
    }

    /// Builds a machine as [`new`](Self::new) does, with the drives and
    /// the clock in `host`.
    pub fn with_host(config: Config, host: Host) -> Self {
        // The 80286 has the address lines for sixteen megabytes, and
        // a machine built around one has a gate on the first line
        // the older processors lacked. Those have lines for one
        // megabyte and no gate.
        let ports = Ports::with_sample_rate(config.sample_rate);
        let (mut mem, ports) = match config.cpu_model {
            CpuModel::Intel8088 | CpuModel::Intel80186 => (Memory::new(), ports),
            CpuModel::Intel80286 => {
                let mem = Memory::with_extended(config.extended_memory_kb);
                // The clock chip gets the time once, here. From now
                // on it keeps its own, by the machine's clock. Its
                // memory says what the machine is made of.
                let rtc = Rtc::new(
                    host.now(),
                    bios::BASE_MEMORY_KILOBYTES,
                    mem.extended_kilobytes() as u16,
                );
                (mem, ports.at_class().with_clock(rtc))
            }
        };
        if config.firmware != Firmware::None {
            bios::install(&mut mem);
        }
        if config.firmware == Firmware::Dos {
            dos::install(&mut mem);
        }
        let mouse = (config.mouse && config.firmware == Firmware::Dos).then(|| {
            Mouse::install(&mut mem);
            Mouse::new()
        });

        let mut dos = Dos::new(config.ansi);
        if mouse.is_some() {
            dos.load_mouse_driver();
        }

        Self {
            cpu: Cpu::new(config.cpu_model),
            mem,
            ports,
            dos,
            mouse,
            host,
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
    ///
    /// With DOS, whatever program was running is gone. One that was
    /// named with [`run_program`](Self::run_program) and had not
    /// started yet still starts once the machine is up again.
    pub fn reset(&mut self) {
        self.cpu.reset();
        self.dos.reset(&mut self.host);
    }

    /// Names a program for DOS to run, and what to put on its command
    /// line.
    ///
    /// `path` is a DOS path, such as `C:\GAMES\ROGUE.COM`. Either
    /// slash will do, and so will either case. A path with no drive
    /// letter is on drive C, or on the first drive there is if there is
    /// no drive C. `arguments` is what would follow the program's name
    /// at a DOS prompt, up to 125 characters of plain ASCII.
    ///
    /// The file is read from its drive during this call, so every way
    /// this can fail is reported here. The program does not start
    /// here. The machine has to run for that, and DOS starts the
    /// program when it is next waiting with nothing else running: as
    /// soon as the machine is up, or within a timer tick if it already
    /// is.
    ///
    /// A file that starts with `MZ` is loaded as an `.EXE` program,
    /// and any other as a `.COM` program, whatever the file is called.
    /// The path has to name the file exactly. There is no command
    /// interpreter to try `.COM` and `.EXE` on a bare name or to look
    /// through other directories.
    ///
    /// Fails with:
    ///
    /// - [`DosError::InvalidFunction`] if the machine has no DOS.
    /// - [`DosError::AccessDenied`] if a program is running, or the
    ///   path names a directory.
    /// - [`DosError::InvalidDrive`] if there is no such drive.
    /// - [`DosError::PathNotFound`] or [`DosError::FileNotFound`] if
    ///   there is no such file.
    /// - [`DosError::InvalidFormat`] if the file is an `.EXE` whose
    ///   header makes no sense.
    /// - [`DosError::InsufficientMemory`] if the file is too big to be
    ///   a `.COM` program, or is an `.EXE` that needs more memory than
    ///   there is.
    /// - [`DosError::InvalidData`] if the arguments are too long or are
    ///   not plain ASCII.
    pub fn run_program(&mut self, path: &str, arguments: &str) -> Result<(), DosError> {
        if self.firmware != Firmware::Dos {
            return Err(DosError::InvalidFunction);
        }
        self.dos.run_program(&mut self.host, path, arguments)
    }

    /// The return code of the last program to end, or `None` if none
    /// has ended since the machine started or since a program was last
    /// named.
    ///
    /// This is how a frontend learns that the program it asked for is
    /// done. A program that ends without giving a code has ended with
    /// zero.
    pub fn exit_code(&self) -> Option<u8> {
        self.dos.exit_code()
    }

    /// Executes one instruction.
    ///
    /// If the processor accepts an interrupt request instead, entering the
    /// interrupt routine is the whole step. If the processor is halted and
    /// no interrupt wakes it, nothing happens.
    ///
    /// Either way the step takes time, and the rest of the machine moves
    /// forward by that much: the timer counts, and may raise an interrupt
    /// for the next step to find. If the video adapter finishes a frame
    /// in that time, the picture is drawn.
    ///
    /// When the processor has arrived at the entry point of a BIOS or
    /// DOS service, the service runs in place of an instruction, and
    /// that is the whole step.
    ///
    /// If the instruction cannot be executed, this returns an error and
    /// leaves the machine exactly as it was.
    pub fn step_instruction(&mut self) -> Result<(), StepError> {
        if !self.run_firmware_service() {
            self.cpu.step_instruction(&mut self.mem, &mut self.ports)?;
        }
        // The registers that say how video memory is reached are
        // behind the ports. If the step changed them, memory has to
        // hear of it before the next one.
        if let Some(access) = self.ports.take_video_access() {
            self.mem.set_video_access(access);
        }
        // The same goes for the gate on address line 20.
        if let Some(open) = self.ports.line_20() {
            self.mem.set_line_20(open);
        }
        self.cycles += self.cycles_per_step;

        let frames = self.ports.frames();
        self.ports.advance(self.cycles_per_step);
        if self.ports.frames() != frames {
            self.ports.draw_frame(&self.mem);
        }
        Ok(())
    }

    /// Runs a BIOS or DOS service if the processor is at the entry
    /// point of one, and moves the processor past it. Returns whether
    /// it did.
    ///
    /// An entry point is a one-byte instruction in the BIOS ROM that
    /// does nothing, so stepping past it by hand leaves the processor
    /// where executing it would have. That is done before the service
    /// runs, because a service may send the processor somewhere else,
    /// and wherever that is has to return to the code after the entry
    /// point.
    ///
    /// The BIOS's entry point for starting an operating system is
    /// where DOS comes in. The BIOS does nothing there itself, and if
    /// the machine has DOS, DOS sets itself up.
    fn run_firmware_service(&mut self) -> bool {
        if self.firmware == Firmware::None
            || self.cpu.is_halted()
            || self.cpu.regs.seg(SegReg::CS) != bios::SEGMENT
        {
            return false;
        }
        let has_dos = self.firmware == Firmware::Dos;
        let entry = self.cpu.ip;

        if let Some(service) = bios::service_at(entry) {
            self.cpu.ip = entry.wrapping_add(1);
            bios::run(service, &mut self.cpu, &mut self.mem, &mut self.ports);
            if has_dos && service == bios::Service::Bootstrap {
                self.dos.boot(&mut self.cpu, &mut self.mem, &mut self.host);
                if self.mouse.is_some() {
                    Mouse::start(&mut self.mem, &mut self.ports);
                }
            }
            return true;
        }
        if let Some(mouse) = &mut self.mouse {
            if entry == mouse::ENTRY {
                self.cpu.ip = entry.wrapping_add(1);
                mouse.call(&mut self.cpu, &self.mem);
                mouse.draw_cursor(&mut self.mem);
                self.request_mouse_interrupt();
                return true;
            }
            if entry == mouse::INTERRUPT_ENTRY {
                self.cpu.ip = entry.wrapping_add(1);
                mouse.interrupt(&mut self.cpu, &mut self.mem);
                self.request_mouse_interrupt();
                return true;
            }
        }
        if has_dos && let Some(service) = dos::service_at(entry) {
            self.cpu.ip = entry.wrapping_add(1);
            self.dos.run(
                service,
                &mut self.cpu,
                &mut self.mem,
                &mut self.ports,
                &mut self.host,
            );
            return true;
        }
        false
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

    /// Runs the machine until the video adapter finishes a frame, and
    /// returns how many cycles that took.
    ///
    /// This is the other way a frontend drives the machine, and the
    /// natural one for a frontend that shows the picture: run a frame,
    /// show [`framebuffer`](Self::framebuffer), repeat. A frame is
    /// finished when the vertical retrace starts, which is the moment
    /// everything on the screen has been drawn. How long that takes
    /// follows the video mode: in text and the other modes with 350 or
    /// 400 lines there are a little over 70 frames a second, and one
    /// takes about 68,098 cycles; with 480 lines there are 60, of
    /// about 79,625 cycles each.
    ///
    /// The frame comes around whatever the program does, so this
    /// returns even when the processor is halted.
    ///
    /// If an instruction cannot be executed, the machine stops in front
    /// of it and this returns the error, as with
    /// [`step_cycles`](Self::step_cycles).
    pub fn step_frame(&mut self) -> Result<u64, StepError> {
        let start = self.cycles;
        let frames = self.ports.frames();
        while self.ports.frames() == frames {
            self.step_instruction()?;
        }
        Ok(self.cycles - start)
    }

    /// The picture, as of the last frame the video adapter finished.
    ///
    /// It is [`frame_size`](Self::frame_size) dots, row after row from
    /// the top left with no gaps between rows. Each dot is a `u32`
    /// holding `0xAARRGGBB`. Read as bytes on a little-endian machine
    /// that is blue, green, red, alpha: the layout usually called BGRA.
    ///
    /// The alpha is always `FFh`, with one exception: before the first
    /// frame is finished nothing has been drawn, and every dot is zero.
    ///
    /// The picture only changes when a frame is finished. Whatever the
    /// program does to the screen in between shows up then.
    pub fn framebuffer(&self) -> &[u32] {
        self.ports.framebuffer()
    }

    /// The width and height of the picture, in dots.
    ///
    /// This is the size of what the video adapter sends to the
    /// monitor, and it changes with the video mode: 720 by 400 for 80
    /// columns of text, 640 by 400 for the 320 by 200 graphics modes
    /// (which the adapter sends with every dot doubled each way), and
    /// so on. It can change whenever a frame is finished, so ask each
    /// time the picture is read.
    ///
    /// None of these sizes is the shape of the screen. A monitor shows
    /// all of them four units wide by three high, and whoever shows
    /// the picture should stretch it to that.
    pub fn frame_size(&self) -> (usize, usize) {
        self.ports.frame_size()
    }

    /// How many frames the video adapter has finished since the
    /// machine was built.
    pub fn frames(&self) -> u64 {
        self.ports.frames()
    }

    /// How many samples of sound the machine makes for each channel
    /// in a second of its own time: what [`Config::sample_rate`]
    /// asked for, or 1,193,182 if it asked for more than that.
    pub fn sample_rate(&self) -> u32 {
        self.ports.sample_rate()
    }

    /// How many moments of sound are waiting to be taken with
    /// [`drain_audio`](Self::drain_audio). Each is two samples, left
    /// and right.
    pub fn audio_available(&self) -> usize {
        self.ports.audio_available()
    }

    /// Moves the sound the machine has made into `out`, oldest first,
    /// and returns how many moments of it were moved.
    ///
    /// The samples are signed 16-bit numbers, in stereo: left, right,
    /// left, right. There are [`Config::sample_rate`] moments for
    /// every second of the machine's time, so a frame at 70 frames a
    /// second and 48,000 samples a second makes about 686 of them. As
    /// many are moved as are waiting and fit in `out`, and the rest
    /// of `out` is left alone.
    ///
    /// Sound is made as the machine runs and kept until it is taken.
    /// Only about a second is kept. When more than that piles up the
    /// oldest goes, so a frontend should take the sound after every
    /// frame.
    ///
    /// The machine keeps its own time, which is not quite the sound
    /// device's. A frontend that plays the samples has to deal with
    /// the two drifting apart, by running the machine a little more
    /// or less as its own buffer empties or fills.
    ///
    /// So far the only thing that makes sound is the PC speaker.
    pub fn drain_audio(&mut self, out: &mut [i16]) -> usize {
        self.ports.drain_audio(out)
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

    /// Reports that the mouse moved: `dx` to the right and `dy` down,
    /// either of which can be negative.
    ///
    /// The unit is the mouse's own, the mickey, which is about a
    /// two-hundredth of an inch of travel. A frontend that has
    /// captured the pointer can pass on the movement its own system
    /// reports, a count for a count. The mouse driver decides where
    /// on the screen that puts the mouse, and a program can change
    /// how far a mickey goes, so there is no way to say "put the
    /// mouse here" from outside.
    ///
    /// A machine with no mouse ignores this. See [`Config::mouse`].
    pub fn mouse_motion(&mut self, dx: i16, dy: i16) {
        if let Some(mouse) = &mut self.mouse {
            mouse.motion(&self.mem, dx, dy);
            mouse.draw_cursor(&mut self.mem);
            self.request_mouse_interrupt();
        }
    }

    /// Holds the mouse's interrupt request line high for as long as
    /// the driver has news that a program's routine has not been
    /// called about, and low otherwise.
    fn request_mouse_interrupt(&mut self) {
        if let Some(mouse) = &self.mouse {
            self.ports
                .request_interrupt(mouse::REQUEST_LINE, mouse.wants_attention());
        }
    }

    /// Reports that a button of the mouse went down or came up.
    ///
    /// A machine with no mouse ignores this. See [`Config::mouse`].
    pub fn mouse_button(&mut self, button: MouseButton, pressed: bool) {
        if let Some(mouse) = &mut self.mouse {
            mouse.button(&self.mem, button, pressed);
            self.request_mouse_interrupt();
        }
    }

    /// The drives and the clock the machine was built with.
    ///
    /// This is for reaching a drive from outside the machine: to see
    /// what a program wrote, or to change what the next one will
    /// find. A file a running program has open is still open, so a
    /// drive is best left alone until the program has ended.
    pub fn host_mut(&mut self) -> &mut Host {
        &mut self.host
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
    use crate::host::MemoryDrive;
    use crate::io::IoBus;

    /// A machine with no BIOS: empty memory and untouched hardware,
    /// for tests that put their own code at the reset address.
    fn bare() -> Config {
        Config {
            firmware: Firmware::None,
            ..Config::default()
        }
    }

    /// A machine with the BIOS and no DOS, which has nothing to start
    /// and waits in the BIOS.
    fn bios_only() -> Config {
        Config {
            firmware: Firmware::Bios,
            ..Config::default()
        }
    }

    /// Everything inside a machine, for telling whether two machines
    /// are in the same state. A machine cannot be compared whole,
    /// because the drives it was handed cannot be.
    fn state(emu: &Emulator) -> (Cpu, Memory, Ports, Dos, u64) {
        (
            emu.cpu.clone(),
            emu.mem.clone(),
            emu.ports.clone(),
            emu.dos.clone(),
            emu.cycles,
        )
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
        let before = state(&emu);

        assert_eq!(emu.step_cycles(0), Ok(0));
        assert_eq!(state(&emu), before);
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
            state(&emu)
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

    /// A machine with an 80286 and the BIOS and no DOS, set up and
    /// waiting in the BIOS, with the timer's interrupt masked so that
    /// the only interrupts are the test's.
    fn at_class_waiting() -> Emulator {
        let mut emu = Emulator::new(Config {
            cpu_model: CpuModel::Intel80286,
            extended_memory_kb: 0,
            ..bios_only()
        });
        emu.step_cycles(1_000).unwrap();
        assert!(emu.cpu().is_halted());
        emu.ports.write_u8(0x21, 0xF9);
        emu
    }

    /// What a controller has in service.
    fn in_service(emu: &mut Emulator, command_port: u16) -> u8 {
        emu.ports.write_u8(command_port, 0x0B);
        emu.ports.read_u8(command_port)
    }

    #[test]
    fn a_request_on_line_9_reaches_the_routine_for_interrupt_0ah() {
        let mut emu = at_class_waiting();
        // A routine for interrupt 0Ah as a program for a PC would
        // have it: it counts in BX and ends the interrupt on the
        // only controller it knows of.
        emu.mem_mut().load(
            0x10000,
            &[
                0x43, //       INC BX
                0xB0, 0x20, // MOV AL, 20h
                0xE6, 0x20, // OUT 20h, AL
                0xCF, //       IRET
            ],
        );
        emu.mem_mut().write_u16(0x0A * 4, 0x0000);
        emu.mem_mut().write_u16(0x0A * 4 + 2, 0x1000);
        emu.cpu_mut().regs.set16(Reg16::BX, 0);
        // Line 9 unmasked on the second controller.
        emu.ports.write_u8(0xA1, 0xFD);

        emu.ports.request_interrupt(9, true);
        emu.step_cycles(1_000).unwrap();

        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 1);
        // The BIOS ended it on the second controller and the routine
        // on the first, so the next one gets through as well.
        assert_eq!(in_service(&mut emu, 0xA0), 0x00);
        assert_eq!(in_service(&mut emu, 0x20), 0x00);
        emu.ports.request_interrupt(9, false);
        emu.ports.request_interrupt(9, true);
        emu.step_cycles(1_000).unwrap();
        assert_eq!(emu.cpu().regs.get16(Reg16::BX), 2);
    }

    #[test]
    fn a_request_nothing_handles_is_ended_on_both_controllers() {
        let mut emu = at_class_waiting();
        emu.ports.write_u8(0xA1, 0x00);
        let ax = emu.cpu().regs.get16(Reg16::AX);

        emu.ports.request_interrupt(12, true);
        emu.step_instruction().unwrap();
        // The processor has taken interrupt 74h, and both
        // controllers have a line in service.
        assert_eq!(emu.cpu().ip, 0xE010);
        assert_eq!(in_service(&mut emu, 0xA0), 0x10);
        assert_eq!(in_service(&mut emu, 0x20), 0x04);

        emu.step_cycles(1_000).unwrap();

        assert!(emu.cpu().is_halted());
        assert_eq!(in_service(&mut emu, 0xA0), 0x00);
        assert_eq!(in_service(&mut emu, 0x20), 0x00);
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), ax);
    }

    /// The BIOS's count of timer ticks since midnight.
    fn tick_count(emu: &Emulator) -> u32 {
        u32::from(emu.mem().read_u16(0x0046C)) | u32::from(emu.mem().read_u16(0x0046E)) << 16
    }

    #[test]
    fn the_bios_counts_timer_ticks_while_the_machine_idles() {
        let mut emu = Emulator::new(bios_only());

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
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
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

    /// Opens the gate on address line 20 through port 92h and stores
    /// 42h at FFFF:0010, the first byte past one megabyte.
    const WRITES_PAST_A_MEGABYTE: [u8; 15] = [
        0xB0, 0x02, //                   MOV AL, 02h
        0xE6, 0x92, //                   OUT 92h, AL
        0xB8, 0xFF, 0xFF, //             MOV AX, FFFFh
        0x8E, 0xD8, //                   MOV DS, AX
        0xC6, 0x06, 0x10, 0x00, 0x42, // MOV BYTE [0010h], 42h
        0xF4, //                         HLT
    ];

    #[test]
    fn an_80286_reaches_past_a_megabyte_once_the_gate_is_open() {
        let mut emu = Emulator::new(Config {
            cpu_model: CpuModel::Intel80286,
            extended_memory_kb: 64,
            ..bare()
        });
        assert!(!emu.mem().line_20());
        assert_eq!(emu.mem().extended_kilobytes(), 64);
        run_from_ram(&mut emu, &WRITES_PAST_A_MEGABYTE);

        for _ in 0..6 {
            emu.step_instruction().unwrap();
        }

        assert!(emu.mem().line_20());
        assert_eq!(emu.mem().read_u8(0x100000), 0x42);
        assert_eq!(emu.mem().read_u8(0x000000), 0x00);
    }

    #[test]
    fn an_80286_has_a_clock_set_from_the_host_that_then_keeps_its_own_time() {
        use crate::host::{DateTime, FixedClock};
        let now = DateTime {
            year: 1991,
            month: 6,
            day: 9,
            hour: 14,
            minute: 30,
            second: 58,
            hundredths: 0,
        };
        let config = Config {
            cpu_model: CpuModel::Intel80286,
            extended_memory_kb: 2048,
            ..bare()
        };
        let mut emu = Emulator::with_host(config, Host::new(Box::new(FixedClock(now))));
        let read = |emu: &mut Emulator, location| {
            emu.ports.write_u8(0x70, location);
            emu.ports.read_u8(0x71)
        };

        assert_eq!(read(&mut emu, 0x00), 0x58);
        assert_eq!(read(&mut emu, 0x09), 0x91);
        // The chip's memory has the extended memory the machine was
        // given: 2,048 KB is 0800h.
        assert_eq!(read(&mut emu, 0x18), 0x08);

        // The host's clock is stopped, and the machine's is not:
        // ten million cycles are a little over two seconds.
        emu.step_cycles(10_000_000).unwrap();

        assert_eq!(read(&mut emu, 0x00), 0x00);
        assert_eq!(read(&mut emu, 0x02), 0x31);
    }

    #[test]
    fn an_8088_has_no_clock_chip() {
        let mut emu = Emulator::new(bare());

        emu.ports.write_u8(0x70, 0x0D);

        assert_eq!(emu.ports.read_u8(0x71), 0xFF);
    }

    #[test]
    fn an_8088_has_no_gate_and_wraps_whatever_a_program_does() {
        let mut emu = Emulator::new(bare());
        assert_eq!(emu.mem().extended_kilobytes(), 0);
        run_from_ram(&mut emu, &WRITES_PAST_A_MEGABYTE);

        for _ in 0..6 {
            emu.step_instruction().unwrap();
        }

        assert!(!emu.mem().line_20());
        assert_eq!(emu.mem().read_u8(0x000000), 0x42);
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
        let mut emu = Emulator::new(bios_only());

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
            state(&emu)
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

    /// A program that sets up one color and puts one character on the
    /// screen: a solid block in color 7, made a medium gray. With no
    /// BIOS to do it, the program also has to say where text is in
    /// memory, how many lines a row of it has, and how many
    /// characters.
    const SHOWS_A_BLOCK: [u8; 56] = [
        0xBA, 0xC6, 0x03, // MOV DX, 03C6h
        0xB0, 0xFF, // MOV AL, FFh
        0xEE, // OUT DX, AL       ; let every color number through
        0xBA, 0xC8, 0x03, // MOV DX, 03C8h
        0xB0, 0x07, // MOV AL, 07h
        0xEE, // OUT DX, AL       ; color table entry 7
        0x42, // INC DX
        0xB0, 0x2A, // MOV AL, 2Ah
        0xEE, // OUT DX, AL       ; red
        0xEE, // OUT DX, AL       ; green
        0xEE, // OUT DX, AL       ; blue
        0xBA, 0xC0, 0x03, // MOV DX, 03C0h
        0xB0, 0x07, // MOV AL, 07h
        0xEE, // OUT DX, AL       ; palette register 7
        0xEE, // OUT DX, AL       ; is color table entry 7
        0xBA, 0xCE, 0x03, // MOV DX, 03CEh
        0xB8, 0x06, 0x0E, // MOV AX, 0E06h
        0xEF, // OUT DX, AX       ; text, with memory at B8000h
        0xBA, 0xB4, 0x03, // MOV DX, 03B4h
        0xB8, 0x09, 0x0F, // MOV AX, 0F09h
        0xEF, // OUT DX, AX       ; sixteen lines to a row
        0xB8, 0x13, 0x28, // MOV AX, 2813h
        0xEF, // OUT DX, AX       ; eighty characters to a row
        0xB8, 0x00, 0xB8, // MOV AX, B800h
        0x8E, 0xC0, // MOV ES, AX
        0x26, 0xC7, 0x06, 0x00, 0x00, 0xDB, 0x07, // MOV WORD PTR ES:[0], 07DBh
        0xF4, // HLT
    ];

    /// A machine with no BIOS, about to run [`SHOWS_A_BLOCK`].
    fn machine_showing_a_block() -> Emulator {
        let mut emu = Emulator::new(bare());
        run_from_ram(&mut emu, &SHOWS_A_BLOCK);
        emu
    }

    /// Sets the timer's third counter making a square wave of 1,193
    /// pulses, which is 1,000 hertz near enough, and lets it through
    /// to the speaker.
    const PLAYS_A_TONE: [u8; 19] = [
        0xB0, 0xB6, // MOV AL, B6h
        0xE6, 0x43, // OUT 43h, AL      ; counter 2, both bytes, square wave
        0xB0, 0xA9, // MOV AL, A9h
        0xE6, 0x42, // OUT 42h, AL
        0xB0, 0x04, // MOV AL, 04h
        0xE6, 0x42, // OUT 42h, AL      ; a count of 04A9h
        0xE4, 0x61, // IN AL, 61h
        0x0C, 0x03, // OR AL, 03h
        0xE6, 0x61, // OUT 61h, AL      ; open the gate and the speaker
        0xF4, // HLT
    ];

    /// Runs the machine for `frames` frames and takes the sound it
    /// made: the left channel, after checking the right is the same.
    fn sound_of(emu: &mut Emulator, frames: usize) -> Vec<i16> {
        for _ in 0..frames {
            emu.step_frame().unwrap();
        }
        let mut samples = vec![0; emu.audio_available() * 2];
        assert_eq!(emu.drain_audio(&mut samples) * 2, samples.len());
        assert_eq!(emu.audio_available(), 0);
        samples
            .chunks(2)
            .map(|moment| {
                assert_eq!(moment[0], moment[1]);
                moment[0]
            })
            .collect()
    }

    #[test]
    fn a_frame_of_a_quiet_machine_is_a_frame_of_silence() {
        let mut emu = Emulator::new(bare());
        run_from_ram(&mut emu, &[0xF4]);

        // The first frame is a short one, since it ends where the
        // first retrace starts. From then on a frame is a seventieth
        // of a second, or close to it.
        sound_of(&mut emu, 1);
        let samples = sound_of(&mut emu, 1);
        assert!((680..=690).contains(&samples.len()), "{}", samples.len());
        assert!(samples.iter().all(|&sample| sample == 0));
    }

    #[test]
    fn a_program_plays_a_tone_through_the_speaker() {
        let mut emu = Emulator::new(bare());
        run_from_ram(&mut emu, &PLAYS_A_TONE);

        // Half a second, give or take.
        let samples = sound_of(&mut emu, 35);
        let waves = samples
            .windows(2)
            .filter(|pair| pair[0] < 0 && pair[1] >= 0)
            .count();
        let hertz = waves * 48_000 / samples.len();
        assert!((997..=1003).contains(&hertz), "{hertz} hertz");
    }

    #[test]
    fn the_tone_is_not_heard_until_the_speaker_is_let_through() {
        // The same program, except that only the gate is opened: the
        // counter runs and nothing listens.
        let mut program = PLAYS_A_TONE;
        program[15] = 0x01;
        let mut emu = Emulator::new(bare());
        run_from_ram(&mut emu, &program);

        let samples = sound_of(&mut emu, 5);
        assert!(samples.iter().all(|&sample| sample == 0));
    }

    #[test]
    fn the_sample_rate_is_the_one_asked_for() {
        let mut emu = Emulator::new(Config {
            sample_rate: 22_050,
            ..bare()
        });
        run_from_ram(&mut emu, &PLAYS_A_TONE);

        assert_eq!(emu.sample_rate(), 22_050);
        let samples = sound_of(&mut emu, 35);
        assert!((10_950..=11_050).contains(&samples.len()));
        let waves = samples
            .windows(2)
            .filter(|pair| pair[0] < 0 && pair[1] >= 0)
            .count();
        let hertz = waves * 22_050 / samples.len();
        assert!((997..=1003).contains(&hertz), "{hertz} hertz");
    }

    #[test]
    fn a_machine_with_no_sample_rate_makes_no_sound() {
        let mut emu = Emulator::new(Config {
            sample_rate: 0,
            ..bare()
        });
        run_from_ram(&mut emu, &PLAYS_A_TONE);

        assert!(sound_of(&mut emu, 5).is_empty());
    }

    #[test]
    fn sound_that_nobody_takes_stops_piling_up_after_a_second() {
        let mut emu = Emulator::new(bare());
        run_from_ram(&mut emu, &PLAYS_A_TONE);

        for _ in 0..140 {
            emu.step_frame().unwrap();
        }
        assert_eq!(emu.audio_available(), 48_000);
    }

    #[test]
    fn the_picture_is_720_by_400_and_empty_before_the_first_frame() {
        let emu = Emulator::new(bare());

        assert_eq!(emu.frame_size(), (720, 400));
        assert_eq!(emu.framebuffer().len(), 720 * 400);
        assert!(emu.framebuffer().iter().all(|&dot| dot == 0));
        assert_eq!(emu.frames(), 0);
    }

    #[test]
    fn stepping_a_frame_runs_until_the_vertical_retrace_starts() {
        let mut emu = machine_showing_a_block();

        let cycles = emu.step_frame().unwrap();

        // The first frame is short, because the beam starts at the top
        // of the picture and the retrace is 412 lines down of 449.
        assert_eq!(emu.frames(), 1);
        assert_eq!(cycles, emu.cycles());
        assert!((62_486..=62_496).contains(&cycles), "{cycles}");

        // After that a frame is a frame: 404,100 dots, 68,098 cycles
        // or so, to the nearest step.
        let cycles = emu.step_frame().unwrap();
        assert_eq!(emu.frames(), 2);
        assert!((68_088..=68_112).contains(&cycles), "{cycles}");
    }

    #[test]
    fn what_a_program_puts_in_video_memory_is_in_the_picture_after_a_frame() {
        let mut emu = machine_showing_a_block();

        emu.step_frame().unwrap();

        let picture = emu.framebuffer();
        // The block fills the eight dots of the first cell that the
        // font draws in, on all sixteen lines.
        assert_eq!(picture[0], 0xFFAA_AAAA);
        assert_eq!(picture[720 + 7], 0xFFAA_AAAA);
        assert_eq!(picture[15 * 720 + 7], 0xFFAA_AAAA);
        // Everything else is black, starting with the cell's ninth dot.
        assert_eq!(picture[720 + 8], 0xFF00_0000);
        assert_eq!(picture[720 + 9], 0xFF00_0000);
        assert_eq!(picture[16 * 720], 0xFF00_0000);
        assert_eq!(picture[720 * 400 - 1], 0xFF00_0000);
    }

    #[test]
    fn the_picture_only_changes_when_a_frame_is_finished() {
        let mut emu = machine_showing_a_block();

        // Long enough for the program to have run, but not a frame.
        emu.step_cycles(10_000).unwrap();
        assert_eq!(emu.mem().read_u8(0xB8000), 0xDB);
        assert!(emu.framebuffer().iter().all(|&dot| dot == 0));

        // Running by cycles draws the picture as well, once a frame
        // has gone by.
        emu.step_cycles(60_000).unwrap();
        assert_eq!(emu.frames(), 1);
        assert_eq!(emu.framebuffer()[0], 0xFFAA_AAAA);
    }

    #[test]
    fn a_frame_goes_by_even_when_the_processor_is_halted() {
        let mut emu = machine_showing_a_block();
        emu.step_frame().unwrap();
        assert!(emu.cpu().is_halted());

        emu.step_frame().unwrap();
        emu.step_frame().unwrap();

        assert_eq!(emu.frames(), 3);
    }

    #[test]
    fn stepping_a_frame_stops_at_an_instruction_that_cannot_be_executed() {
        let mut emu = Emulator::new(bare());
        // NOP, then an opcode the processor does not have.
        run_from_ram(&mut emu, &[0x90, 0xF1]);

        assert!(emu.step_frame().is_err());
        assert_eq!(emu.cpu().ip, 1);
        assert_eq!(emu.frames(), 0);
    }

    #[test]
    fn two_machines_given_the_same_program_draw_the_same_picture() {
        let mut first = machine_showing_a_block();
        let mut second = machine_showing_a_block();

        for _ in 0..40 {
            first.step_frame().unwrap();
            second.step_frame().unwrap();
        }

        assert_eq!(first.cycles(), second.cycles());
        assert_eq!(first.framebuffer(), second.framebuffer());
    }

    #[test]
    fn a_machine_with_the_bios_starts_with_a_blank_screen_and_a_cursor() {
        let mut emu = started();

        emu.step_frame().unwrap();

        let picture = emu.framebuffer();
        // The cursor: lines 13 and 14 of the first cell, in gray.
        assert_eq!(picture[12 * 720], 0xFF00_0000);
        assert_eq!(picture[13 * 720], 0xFFAA_AAAA);
        assert_eq!(picture[14 * 720 + 8], 0xFFAA_AAAA);
        assert_eq!(picture[15 * 720], 0xFF00_0000);
        // And nothing else.
        let lit = picture.iter().filter(|&&dot| dot != 0xFF00_0000).count();
        assert_eq!(lit, 18);
    }

    #[test]
    fn a_program_can_print_through_interrupt_10h() {
        let mut emu = started();
        run_from_ram(
            &mut emu,
            &[
                0xB4, 0x0E, // MOV AH, 0Eh
                0xB0, 0xDB, // MOV AL, DBh   ; a solid block
                0xCD, 0x10, // INT 10h
                0xB0, 0x48, // MOV AL, 'H'
                0xCD, 0x10, // INT 10h
                0xF4, // HLT
            ],
        );

        emu.step_frame().unwrap();

        assert_eq!(emu.mem().read_u16(0xB8000), 0x07DB);
        assert_eq!(emu.mem().read_u16(0xB8002), 0x0748);

        let picture = emu.framebuffer();
        // The block fills its cell, ninth dot included.
        assert_eq!(picture[0], 0xFFAA_AAAA);
        assert_eq!(picture[15 * 720 + 8], 0xFFAA_AAAA);
        // The H has its two uprights and nothing on its top line.
        assert_eq!(picture[9], 0xFF00_0000);
        assert_eq!(picture[5 * 720 + 9 + 1], 0xFFAA_AAAA);
        assert_eq!(picture[5 * 720 + 9 + 5], 0xFFAA_AAAA);
        // The cursor has moved on to the third cell.
        assert_eq!(picture[13 * 720 + 18], 0xFFAA_AAAA);
        assert_eq!(picture[13 * 720 + 9], 0xFF00_0000);
    }

    // --- DOS -------------------------------------------------------------

    /// MOV AX, 4C2Ah / INT 21h: ends with a return code of 2Ah.
    const ENDS_WITH_42: [u8; 5] = [0xB8, 0x2A, 0x4C, 0xCD, 0x21];

    /// Prints "Hi" through the BIOS and returns.
    const SAYS_HI: [u8; 13] = [
        0xB4, 0x0E, // MOV AH, 0Eh
        0xB0, 0x48, // MOV AL, 'H'
        0xCD, 0x10, // INT 10h
        0xB4, 0x0E, // MOV AH, 0Eh
        0xB0, 0x69, // MOV AL, 'i'
        0xCD, 0x10, // INT 10h
        0xC3, // RET
    ];

    /// JMP to itself: never ends.
    const SPINS: [u8; 2] = [0xEB, 0xFE];

    /// A machine with DOS and a drive C holding the given files.
    fn dos_machine(files: &[(&str, &[u8])]) -> Emulator {
        let mut drive = MemoryDrive::new();
        for (name, contents) in files {
            drive.insert(name, contents).unwrap();
        }
        let mut host = Host::default();
        host.mount('C', Box::new(drive)).unwrap();
        Emulator::with_host(Config::default(), host)
    }

    /// Runs a machine until the program it was given ends, and returns
    /// the program's return code. Gives up after about a second of
    /// emulated time.
    fn run_to_the_end(emu: &mut Emulator) -> Option<u8> {
        for _ in 0..500 {
            if emu.exit_code().is_some() {
                break;
            }
            emu.step_cycles(10_000).unwrap();
        }
        emu.exit_code()
    }

    /// What is on a row of the screen, without the blanks at the end.
    fn row(emu: &Emulator, row: u32) -> String {
        let text: String = (0..80)
            .map(|column| char::from(emu.mem().read_u8(0xB8000 + (row * 80 + column) * 2)))
            .collect();
        text.trim_end().to_string()
    }

    #[test]
    fn a_machine_has_dos_unless_configured_otherwise() {
        assert_eq!(Config::default().firmware, Firmware::Dos);
    }

    #[test]
    fn with_no_program_named_dos_sets_itself_up_and_waits() {
        let mut emu = Emulator::new(Config::default());

        emu.step_cycles(10_000).unwrap();

        // Halted in DOS's idle loop, with interrupts enabled.
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xF000);
        assert_eq!(emu.cpu().ip, 0xD003);
        assert!(emu.cpu().flags.contains(Flags::IF));
        assert_eq!(emu.cpu().regs.seg(SegReg::SS), 0x0030);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
        // Interrupt 21h leads to DOS, and all of memory is one free
        // block.
        assert_eq!(emu.mem().read_u16(0x21 * 4), 0xD020);
        assert_eq!(emu.mem().read_u16(0x21 * 4 + 2), 0xF000);
        assert_eq!(emu.mem().read_u8(0x10000), b'Z');
        assert_eq!(emu.exit_code(), None);
    }

    #[test]
    fn dos_takes_the_time_from_the_clock_it_is_given() {
        use crate::host::{DateTime, FixedClock};
        let noon = DateTime {
            year: 1991,
            month: 4,
            day: 9,
            hour: 12,
            minute: 0,
            second: 0,
            hundredths: 0,
        };
        let mut emu = Emulator::with_host(Config::default(), Host::new(Box::new(FixedClock(noon))));
        emu.step_frame().unwrap();
        // Noon is tick 786,520 of the day, and a frame is too short
        // for more than one more.
        assert!((786_520..=786_521).contains(&tick_count(&emu)));

        // The clock is asked once. A second of the machine running is
        // a second on its clock, whatever the host's says.
        emu.step_cycles(4_772_727).unwrap();
        assert!((786_538..=786_540).contains(&tick_count(&emu)));
    }

    #[test]
    fn dos_keeps_waiting_through_timer_ticks() {
        let mut emu = Emulator::new(Config::default());
        emu.step_cycles(1_000_000).unwrap();
        // Four ticks in all. One came while the BIOS was starting, and
        // DOS set the count from the clock after it, which is at
        // midnight when no clock is supplied.
        assert_eq!(tick_count(&emu), 3);
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().ip, 0xD003);
        assert_eq!(emu.cpu().regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn a_machine_with_the_bios_alone_has_no_dos() {
        let mut emu = Emulator::new(bios_only());
        emu.step_cycles(10_000).unwrap();
        assert_eq!(emu.mem().read_u16(0x21 * 4), 0);
        assert_eq!(emu.mem().read_u8(0xFD020), 0);
        assert_eq!(
            emu.run_program("C:\\ANY.COM", ""),
            Err(DosError::InvalidFunction)
        );
    }

    #[test]
    fn a_machine_with_no_firmware_cannot_run_a_program() {
        let mut emu = Emulator::new(bare());
        assert_eq!(
            emu.run_program("C:\\ANY.COM", ""),
            Err(DosError::InvalidFunction)
        );
    }

    #[test]
    fn a_named_program_runs_and_its_return_code_comes_back() {
        let mut emu = dos_machine(&[("ANSWER.COM", &ENDS_WITH_42)]);
        assert_eq!(emu.run_program("C:\\ANSWER.COM", ""), Ok(()));
        assert_eq!(emu.exit_code(), None);

        assert_eq!(run_to_the_end(&mut emu), Some(0x2A));

        // DOS is waiting again, with all of memory free.
        emu.step_cycles(1_000).unwrap();
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().ip, 0xD003);
        assert_eq!(emu.mem().read_u16(0x01001), 0);
    }

    #[test]
    fn a_program_starts_as_soon_as_the_machine_is_up() {
        let mut emu = dos_machine(&[("SPINS.COM", &SPINS)]);
        emu.run_program("SPINS.COM", "").unwrap();

        // The BIOS sets the machine up, the first timer tick is
        // counted, and interrupt 19h leads to DOS, which finds the
        // program waiting. That is a few dozen steps.
        for _ in 0..50 {
            if emu.cpu().regs.seg(SegReg::CS) != 0xF000 && emu.cycles() > 0 {
                break;
            }
            emu.step_instruction().unwrap();
        }

        assert_eq!(emu.cpu().ip, 0x0100);
        let psp = emu.cpu().regs.seg(SegReg::CS);
        assert_eq!(psp, 0x1004);
        assert_eq!(emu.mem().read_u16(u32::from(psp) * 16), 0x20CD);
    }

    #[test]
    fn a_program_that_just_returns_ends_through_its_psp() {
        let mut emu = dos_machine(&[("HI.COM", &SAYS_HI)]);
        emu.run_program("C:\\HI.COM", "").unwrap();

        assert_eq!(run_to_the_end(&mut emu), Some(0));
        assert_eq!(row(&emu, 0), "Hi");
    }

    #[test]
    fn a_program_can_end_with_interrupt_20h() {
        let mut emu = dos_machine(&[("QUIT.COM", &[0xCD, 0x20])]);
        emu.run_program("QUIT.COM", "").unwrap();
        assert_eq!(run_to_the_end(&mut emu), Some(0));
    }

    #[test]
    fn a_program_named_while_dos_waits_starts_within_a_tick() {
        let mut emu = dos_machine(&[("ANSWER.COM", &ENDS_WITH_42), ("QUIT.COM", &[0xCD, 0x20])]);
        emu.step_cycles(100_000).unwrap();
        assert!(emu.cpu().is_halted());

        emu.run_program("ANSWER.COM", "").unwrap();
        assert_eq!(run_to_the_end(&mut emu), Some(0x2A));

        // And another after that.
        emu.run_program("QUIT.COM", "").unwrap();
        assert_eq!(emu.exit_code(), None);
        assert_eq!(run_to_the_end(&mut emu), Some(0));
    }

    #[test]
    fn a_program_cannot_be_named_while_another_runs() {
        let mut emu = dos_machine(&[("SPINS.COM", &SPINS), ("QUIT.COM", &[0xCD, 0x20])]);
        emu.run_program("SPINS.COM", "").unwrap();
        emu.step_cycles(10_000).unwrap();
        assert_eq!(emu.run_program("QUIT.COM", ""), Err(DosError::AccessDenied));
        assert_eq!(emu.exit_code(), None);
    }

    #[test]
    fn a_program_that_is_not_there_is_reported_when_it_is_named() {
        let mut emu = dos_machine(&[("QUIT.COM", &[0xCD, 0x20])]);
        assert_eq!(
            emu.run_program("MISSING.COM", ""),
            Err(DosError::FileNotFound)
        );
        assert_eq!(
            emu.run_program("D:QUIT.COM", ""),
            Err(DosError::InvalidDrive)
        );
        assert_eq!(
            Emulator::new(Config::default()).run_program("QUIT.COM", ""),
            Err(DosError::InvalidDrive)
        );
    }

    #[test]
    fn a_reset_ends_the_running_program_without_a_return_code() {
        let mut emu = dos_machine(&[("SPINS.COM", &SPINS), ("QUIT.COM", &[0xCD, 0x20])]);
        emu.run_program("SPINS.COM", "").unwrap();
        emu.step_cycles(10_000).unwrap();
        assert_eq!(emu.cpu().ip, 0x0100);

        emu.reset();
        emu.step_cycles(10_000).unwrap();

        // DOS is up again and waiting, and will take a new program.
        assert!(emu.cpu().is_halted());
        assert_eq!(emu.cpu().ip, 0xD003);
        assert_eq!(emu.exit_code(), None);
        emu.run_program("QUIT.COM", "").unwrap();
        assert_eq!(run_to_the_end(&mut emu), Some(0));
    }

    #[test]
    fn the_same_program_run_twice_ends_in_the_same_state() {
        let run = || {
            let mut emu = dos_machine(&[("HI.COM", &SAYS_HI)]);
            emu.run_program("HI.COM", "").unwrap();
            emu.step_cycles(200_000).unwrap();
            assert_eq!(emu.exit_code(), Some(0));
            state(&emu)
        };

        assert_eq!(run(), run());
    }
}
