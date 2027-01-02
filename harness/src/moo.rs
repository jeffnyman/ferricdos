//! A reader for MOO test files.
//!
//! MOO ("Machine Opcode Operation") is the chunked binary format the
//! SingleStepTests project uses to publish CPU tests recorded from real
//! hardware. This reader follows the MOO File Format Specification,
//! version 1.2, from <https://github.com/dbalsom/moo>.
//!
//! Only what is needed to check an instruction's effect on registers and
//! memory is read. The per-clock bus activity is skipped, because FerricDOS
//! is not cycle-accurate.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use flate2::read::GzDecoder;

/// A register in a test's recorded state, in the order MOO stores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Register {
    Ax,
    Bx,
    Cx,
    Dx,
    Cs,
    Ss,
    Ds,
    Es,
    Sp,
    Bp,
    Si,
    Di,
    Ip,
    Flags,
}

impl Register {
    /// Every register, in the order MOO stores them.
    pub const ALL: [Register; 14] = [
        Register::Ax,
        Register::Bx,
        Register::Cx,
        Register::Dx,
        Register::Cs,
        Register::Ss,
        Register::Ds,
        Register::Es,
        Register::Sp,
        Register::Bp,
        Register::Si,
        Register::Di,
        Register::Ip,
        Register::Flags,
    ];

    /// The register's conventional lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            Register::Ax => "ax",
            Register::Bx => "bx",
            Register::Cx => "cx",
            Register::Dx => "dx",
            Register::Cs => "cs",
            Register::Ss => "ss",
            Register::Ds => "ds",
            Register::Es => "es",
            Register::Sp => "sp",
            Register::Bp => "bp",
            Register::Si => "si",
            Register::Di => "di",
            Register::Ip => "ip",
            Register::Flags => "flags",
        }
    }
}

/// A value for some or all of the registers.
///
/// MOO stores only the registers that matter in a given place. A final state
/// lists just the registers an instruction changed, for example.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RegisterValues([Option<u16>; 14]);

impl RegisterValues {
    /// The value recorded for a register, if there is one.
    pub fn get(&self, register: Register) -> Option<u16> {
        self.0[register as usize]
    }

    /// Records a value for a register.
    pub fn set(&mut self, register: Register, value: u16) {
        self.0[register as usize] = Some(value);
    }

    /// Whether every register has a value.
    pub fn is_complete(&self) -> bool {
        self.0.iter().all(Option::is_some)
    }
}

/// One byte of memory: a physical address and the value there.
pub type RamEntry = (u32, u8);

/// One recorded test: a machine state, and the state the real processor
/// was in after running from it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Test {
    /// The test's position in its file, counting from zero.
    pub index: u32,
    /// A readable form of the instruction, such as `add ax, bx`.
    pub name: String,
    /// The bytes of the instruction.
    pub bytes: Vec<u8>,
    /// Every register before the instruction ran.
    pub initial_regs: RegisterValues,
    /// The memory the test needs in place before the instruction runs.
    pub initial_ram: Vec<RamEntry>,
    /// The registers the instruction changed, with their new values.
    pub final_regs: RegisterValues,
    /// Masks for this test that clear bits the processor leaves undefined.
    pub final_masks: RegisterValues,
    /// The memory the instruction changed, with its new values.
    pub final_ram: Vec<RamEntry>,
    /// The exception the instruction ended in, if it did.
    pub exception: Option<Exception>,
    /// A SHA-1 hash that identifies the test across the whole suite.
    pub hash: [u8; 20],
}

/// An exception an instruction ended in, which the later suites note
/// so that a reader does not have to work it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exception {
    /// The number of the exception, which is also its interrupt.
    pub number: u8,
    /// Where in memory the processor pushed the flags. Flags an
    /// instruction leaves undefined are undefined there too.
    pub flags_address: u32,
}

impl Test {
    /// The hash as lowercase hexadecimal, as revocation lists write it.
    pub fn hash_hex(&self) -> String {
        self.hash.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// The contents of one MOO file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TestFile {
    /// The processor the tests were recorded on, such as `8088`.
    pub cpu: String,
    /// Masks that apply to every test in the file.
    pub masks: RegisterValues,
    /// The tests.
    pub tests: Vec<Test>,
}

/// Why a MOO file could not be read.
#[derive(Debug)]
pub enum MooError {
    /// The file could not be read or decompressed.
    Io(io::Error),
    /// The data does not begin with a `MOO ` chunk.
    NotMoo,
    /// The file uses a major format version this reader does not know.
    UnsupportedVersion { major: u8, minor: u8 },
    /// The data ended in the middle of a chunk or field.
    Truncated,
    /// A test does not give a starting value for every register.
    IncompleteInitialState { test_index: u32 },
}

impl fmt::Display for MooError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not read the file: {error}"),
            Self::NotMoo => write!(f, "the data is not a MOO file"),
            Self::UnsupportedVersion { major, minor } => {
                write!(f, "MOO version {major}.{minor} is not supported")
            }
            Self::Truncated => write!(f, "the data ends in the middle of a chunk"),
            Self::IncompleteInitialState { test_index } => write!(
                f,
                "test {test_index} does not give a starting value for every register"
            ),
        }
    }
}

impl std::error::Error for MooError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for MooError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Reads a gzip-compressed MOO file, which is how the tests are published.
pub fn read_gz_file(path: &Path) -> Result<TestFile, MooError> {
    let mut data = Vec::new();
    GzDecoder::new(File::open(path)?).read_to_end(&mut data)?;
    parse(&data)
}

/// Parses the uncompressed contents of a MOO file.
pub fn parse(data: &[u8]) -> Result<TestFile, MooError> {
    let mut reader = Reader::new(data);

    let (id, mut header) = reader.chunk().map_err(|_| MooError::NotMoo)?;
    if &id != b"MOO " {
        return Err(MooError::NotMoo);
    }
    let major = header.u8()?;
    let minor = header.u8()?;
    if major != 1 {
        return Err(MooError::UnsupportedVersion { major, minor });
    }
    header.skip(2)?; // Reserved.
    let test_count = header.u32()?;
    let cpu = String::from_utf8_lossy(header.bytes(4)?)
        .trim_end()
        .to_owned();

    let mut file = TestFile {
        cpu,
        masks: RegisterValues::default(),
        // The count comes from the file, so cap what is reserved up front.
        tests: Vec::with_capacity(test_count.min(1 << 16) as usize),
    };

    while !reader.is_empty() {
        let (id, mut payload) = reader.chunk()?;
        match &id {
            b"RMSK" => file.masks = register_values(&mut payload)?,
            b"TEST" => file.tests.push(test(&mut payload)?),
            // Anything else, including chunks added to the format later.
            _ => {}
        }
    }

    Ok(file)
}

fn test(payload: &mut Reader<'_>) -> Result<Test, MooError> {
    let mut test = Test {
        index: payload.u32()?,
        ..Test::default()
    };

    while !payload.is_empty() {
        let (id, mut chunk) = payload.chunk()?;
        match &id {
            b"NAME" => {
                test.name = String::from_utf8_lossy(chunk.counted_bytes()?).into_owned();
            }
            b"BYTS" => test.bytes = chunk.counted_bytes()?.to_vec(),
            b"INIT" => {
                let state = state(&mut chunk)?;
                test.initial_regs = state.regs;
                test.initial_ram = state.ram;
            }
            b"FINA" => {
                let state = state(&mut chunk)?;
                test.final_regs = state.regs;
                test.final_masks = state.masks;
                test.final_ram = state.ram;
            }
            b"HASH" => test.hash.copy_from_slice(chunk.bytes(20)?),
            b"EXCP" => {
                test.exception = Some(Exception {
                    number: chunk.u8()?,
                    flags_address: chunk.u32()?,
                });
            }
            _ => {}
        }
    }

    if !test.initial_regs.is_complete() {
        return Err(MooError::IncompleteInitialState {
            test_index: test.index,
        });
    }
    Ok(test)
}

#[derive(Default)]
struct State {
    regs: RegisterValues,
    masks: RegisterValues,
    ram: Vec<RamEntry>,
}

fn state(payload: &mut Reader<'_>) -> Result<State, MooError> {
    let mut state = State::default();

    while !payload.is_empty() {
        let (id, mut chunk) = payload.chunk()?;
        match &id {
            b"REGS" => state.regs = register_values(&mut chunk)?,
            b"RMSK" => state.masks = register_values(&mut chunk)?,
            b"RAM " => {
                let count = chunk.u32()?;
                for _ in 0..count {
                    let address = chunk.u32()?;
                    let value = chunk.u8()?;
                    state.ram.push((address, value));
                }
            }
            _ => {}
        }
    }

    Ok(state)
}

/// Reads a `REGS` or `RMSK` payload: a bitmask saying which registers are
/// present, then one word for each of them.
fn register_values(chunk: &mut Reader<'_>) -> Result<RegisterValues, MooError> {
    let present = chunk.u16()?;
    let mut values = RegisterValues::default();

    for bit in 0..16 {
        if present & (1 << bit) == 0 {
            continue;
        }
        let value = chunk.u16()?;
        // Bits past the last register this reader knows still carry a word.
        if let Some(&register) = Register::ALL.get(bit) {
            values.set(register, value);
        }
    }

    Ok(values)
}

/// A cursor over little-endian data.
struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn bytes(&mut self, count: usize) -> Result<&'a [u8], MooError> {
        let (taken, rest) = self
            .data
            .split_at_checked(count)
            .ok_or(MooError::Truncated)?;
        self.data = rest;
        Ok(taken)
    }

    fn skip(&mut self, count: usize) -> Result<(), MooError> {
        self.bytes(count).map(|_| ())
    }

    fn u8(&mut self) -> Result<u8, MooError> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, MooError> {
        let bytes = self.bytes(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, MooError> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Reads a length and then that many bytes.
    fn counted_bytes(&mut self) -> Result<&'a [u8], MooError> {
        let count = self.u32()?;
        self.bytes(count as usize)
    }

    /// Reads a chunk: a four-character type, a length, and a payload.
    ///
    /// The payload comes back as its own reader, so whatever a chunk's
    /// parser leaves unread is skipped. That is what the format asks of a
    /// reader, and it is how newer files stay readable.
    fn chunk(&mut self) -> Result<([u8; 4], Reader<'a>), MooError> {
        let id = self.bytes(4)?;
        let id = [id[0], id[1], id[2], id[3]];
        let length = self.u32()?;
        let payload = self.bytes(length as usize)?;
        Ok((id, Reader::new(payload)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wraps a payload in a chunk header.
    fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn header(major: u8, test_count: u32) -> Vec<u8> {
        let mut payload = vec![major, 2, 0, 0];
        payload.extend_from_slice(&test_count.to_le_bytes());
        payload.extend_from_slice(b"8088");
        chunk(b"MOO ", &payload)
    }

    /// A `REGS` or `RMSK` payload holding the given registers.
    fn regs(values: &[(Register, u16)]) -> Vec<u8> {
        let mut present = 0u16;
        for (register, _) in values {
            present |= 1 << (*register as u16);
        }
        let mut payload = present.to_le_bytes().to_vec();
        for register in Register::ALL {
            if let Some((_, value)) = values.iter().find(|(r, _)| *r == register) {
                payload.extend_from_slice(&value.to_le_bytes());
            }
        }
        payload
    }

    fn ram(entries: &[RamEntry]) -> Vec<u8> {
        let mut payload = (entries.len() as u32).to_le_bytes().to_vec();
        for (address, value) in entries {
            payload.extend_from_slice(&address.to_le_bytes());
            payload.push(*value);
        }
        payload
    }

    fn counted(bytes: &[u8]) -> Vec<u8> {
        let mut payload = (bytes.len() as u32).to_le_bytes().to_vec();
        payload.extend_from_slice(bytes);
        payload
    }

    /// Every register, each holding 0x1000 plus its position.
    fn all_regs() -> Vec<(Register, u16)> {
        Register::ALL
            .iter()
            .map(|&register| (register, 0x1000 + register as u16))
            .collect()
    }

    /// A complete test chunk for `nop` at index 7.
    fn nop_test() -> Vec<u8> {
        let mut initial = chunk(b"REGS", &regs(&all_regs()));
        initial.extend(chunk(b"RAM ", &ram(&[(0x12345, 0x90), (0x12346, 0x90)])));
        initial.extend(chunk(b"QUEU", &counted(&[0x90])));

        let mut fin = chunk(b"REGS", &regs(&[(Register::Ip, 0x100D)]));
        fin.extend(chunk(b"RMSK", &regs(&[(Register::Flags, 0xF7FF)])));
        fin.extend(chunk(b"RAM ", &ram(&[(0x00400, 0xAB)])));

        let mut payload = 7u32.to_le_bytes().to_vec();
        payload.extend(chunk(b"GMET", &[0; 10]));
        payload.extend(chunk(b"NAME", &counted(b"nop")));
        payload.extend(chunk(b"BYTS", &counted(&[0x90])));
        payload.extend(chunk(b"INIT", &initial));
        payload.extend(chunk(b"FINA", &fin));
        payload.extend(chunk(b"CYCL", &[0; 19]));
        payload.extend(chunk(b"HASH", &[0xAB; 20]));
        chunk(b"TEST", &payload)
    }

    #[test]
    fn a_whole_file_is_read() {
        let mut data = header(1, 1);
        data.extend(chunk(b"META", &[0; 31]));
        data.extend(nop_test());

        let file = parse(&data).unwrap();

        assert_eq!(file.cpu, "8088");
        assert_eq!(file.tests.len(), 1);

        let test = &file.tests[0];
        assert_eq!(test.index, 7);
        assert_eq!(test.name, "nop");
        assert_eq!(test.bytes, [0x90]);
        assert_eq!(test.initial_regs.get(Register::Ax), Some(0x1000));
        assert_eq!(test.initial_regs.get(Register::Flags), Some(0x100D));
        assert_eq!(test.initial_ram, [(0x12345, 0x90), (0x12346, 0x90)]);
        assert_eq!(test.final_regs.get(Register::Ip), Some(0x100D));
        assert_eq!(test.final_regs.get(Register::Ax), None);
        assert_eq!(test.final_masks.get(Register::Flags), Some(0xF7FF));
        assert_eq!(test.final_ram, [(0x00400, 0xAB)]);
        assert_eq!(test.hash, [0xAB; 20]);
    }

    #[test]
    fn an_exception_is_read_with_where_its_flags_went() {
        // The test chunk again, with an EXCP chunk on the end: the
        // exception's number, then the address of the pushed flags.
        let test = nop_test();
        let mut payload = test[8..].to_vec();
        let mut exception = vec![13];
        exception.extend_from_slice(&0x0004_2B1Du32.to_le_bytes());
        payload.extend(chunk(b"EXCP", &exception));

        let mut data = header(1, 1);
        data.extend(chunk(b"META", &[0; 31]));
        data.extend(chunk(b"TEST", &payload));
        let file = parse(&data).unwrap();

        assert_eq!(
            file.tests[0].exception,
            Some(Exception {
                number: 13,
                flags_address: 0x42B1D
            })
        );
    }

    #[test]
    fn a_test_with_no_exception_says_so() {
        let mut data = header(1, 1);
        data.extend(chunk(b"META", &[0; 31]));
        data.extend(nop_test());

        assert_eq!(parse(&data).unwrap().tests[0].exception, None);
    }

    #[test]
    fn registers_are_read_in_the_documented_order() {
        let payload = regs(&all_regs());
        let values = register_values(&mut Reader::new(&payload)).unwrap();

        let order = [
            "ax", "bx", "cx", "dx", "cs", "ss", "ds", "es", "sp", "bp", "si", "di", "ip", "flags",
        ];
        for (position, register) in Register::ALL.into_iter().enumerate() {
            assert_eq!(register.name(), order[position]);
            assert_eq!(values.get(register), Some(0x1000 + position as u16));
        }
    }

    #[test]
    fn a_file_wide_mask_is_kept_apart_from_per_test_masks() {
        let mut data = header(1, 1);
        data.extend(chunk(b"RMSK", &regs(&[(Register::Flags, 0xFFEF)])));
        data.extend(nop_test());

        let file = parse(&data).unwrap();

        assert_eq!(file.masks.get(Register::Flags), Some(0xFFEF));
        assert_eq!(file.tests[0].final_masks.get(Register::Flags), Some(0xF7FF));
    }

    #[test]
    fn unknown_chunks_are_skipped_at_every_level() {
        let mut data = header(1, 1);
        data.extend(chunk(b"WHAT", &[1, 2, 3]));
        data.extend(nop_test());
        data.extend(chunk(b"WHO ", &[]));

        let file = parse(&data).unwrap();
        assert_eq!(file.tests.len(), 1);
    }

    #[test]
    fn a_longer_header_from_a_newer_file_is_accepted() {
        let mut payload = vec![1, 9, 0, 0];
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(b"V20 ");
        payload.extend_from_slice(&[0xEE; 8]);
        let data = chunk(b"MOO ", &payload);

        let file = parse(&data).unwrap();
        assert_eq!(file.cpu, "V20");
        assert!(file.tests.is_empty());
    }

    #[test]
    fn data_that_is_not_moo_is_rejected() {
        assert!(matches!(parse(b""), Err(MooError::NotMoo)));
        assert!(matches!(parse(b"{\"idx\": 0}"), Err(MooError::NotMoo)));
        assert!(matches!(
            parse(&chunk(b"TEST", &[0; 4])),
            Err(MooError::NotMoo)
        ));
    }

    #[test]
    fn an_unknown_major_version_is_rejected() {
        assert!(matches!(
            parse(&header(2, 0)),
            Err(MooError::UnsupportedVersion { major: 2, minor: 2 })
        ));
    }

    #[test]
    fn a_file_cut_short_is_reported_as_truncated() {
        let mut data = header(1, 1);
        data.extend(nop_test());

        for cut in [data.len() - 1, data.len() - 30, 25] {
            assert!(
                matches!(parse(&data[..cut]), Err(MooError::Truncated)),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn a_test_without_a_full_starting_state_is_rejected() {
        let initial = chunk(b"REGS", &regs(&[(Register::Ax, 1)]));
        let mut payload = 3u32.to_le_bytes().to_vec();
        payload.extend(chunk(b"INIT", &initial));

        let mut data = header(1, 1);
        data.extend(chunk(b"TEST", &payload));

        assert!(matches!(
            parse(&data),
            Err(MooError::IncompleteInitialState { test_index: 3 })
        ));
    }

    #[test]
    fn the_hash_is_written_as_lowercase_hex() {
        let mut test = Test::default();
        test.hash[0] = 0xD7;
        test.hash[19] = 0x6F;
        let hex = test.hash_hex();
        assert_eq!(hex.len(), 40);
        assert!(hex.starts_with("d700"));
        assert!(hex.ends_with("006f"));
    }
}
