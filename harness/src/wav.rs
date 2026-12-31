//! Writes sound as a WAV file, so that what a program played can be
//! listened to.
//!
//! The layout is the plainest one in Microsoft and IBM's "Multimedia
//! Programming Interface and Data Specifications 1.0" (1991): a
//! `RIFF` chunk of type `WAVE` holding a `fmt ` chunk that describes
//! the samples and a `data` chunk that is the samples. They are what
//! the machine makes: signed 16-bit numbers, low byte first, left
//! then right.

use std::io::{self, Write};

/// Left and right.
const CHANNELS: u16 = 2;

/// The bytes one sample takes.
const SAMPLE_BYTES: u16 = 2;

/// The format tag for plain, uncompressed samples.
const PCM: u16 = 1;

/// The bytes of the file that come between the size near its start
/// and the samples.
const HEADER_AFTER_SIZE: u32 = 36;

/// Writes `samples` to `out` as a WAV file that plays `sample_rate`
/// moments of sound a second, each a left and a right sample.
///
/// Fails if `out` does, or if there is more sound than a WAV file
/// can say it holds, which is four gigabytes.
pub fn write(out: &mut impl Write, sample_rate: u32, samples: &[i16]) -> io::Result<()> {
    let too_long = || io::Error::new(io::ErrorKind::InvalidInput, "too much sound for a WAV file");
    let data_bytes = u32::try_from(samples.len())
        .ok()
        .and_then(|count| count.checked_mul(u32::from(SAMPLE_BYTES)))
        .filter(|bytes| bytes.checked_add(HEADER_AFTER_SIZE).is_some())
        .ok_or_else(too_long)?;
    let moment_bytes = CHANNELS * SAMPLE_BYTES;

    out.write_all(b"RIFF")?;
    out.write_all(&(HEADER_AFTER_SIZE + data_bytes).to_le_bytes())?;
    out.write_all(b"WAVE")?;

    out.write_all(b"fmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&PCM.to_le_bytes())?;
    out.write_all(&CHANNELS.to_le_bytes())?;
    out.write_all(&sample_rate.to_le_bytes())?;
    out.write_all(&(sample_rate * u32::from(moment_bytes)).to_le_bytes())?;
    out.write_all(&moment_bytes.to_le_bytes())?;
    out.write_all(&(SAMPLE_BYTES * 8).to_le_bytes())?;

    out.write_all(b"data")?;
    out.write_all(&data_bytes.to_le_bytes())?;
    for sample in samples {
        out.write_all(&sample.to_le_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_a_header_and_then_the_samples() {
        let mut file = Vec::new();
        write(&mut file, 48_000, &[1, -1, 0x1234, -2]).unwrap();

        #[rustfmt::skip]
        let expected = [
            b'R', b'I', b'F', b'F', 44, 0, 0, 0, b'W', b'A', b'V', b'E',
            b'f', b'm', b't', b' ', 16, 0, 0, 0,
            1, 0, //                   plain samples
            2, 0, //                   two channels
            0x80, 0xBB, 0x00, 0x00, // 48,000 moments a second
            0x00, 0xEE, 0x02, 0x00, // 192,000 bytes a second
            4, 0, //                   four bytes to a moment
            16, 0, //                  sixteen bits to a sample
            b'd', b'a', b't', b'a', 8, 0, 0, 0,
            0x01, 0x00, 0xFF, 0xFF, 0x34, 0x12, 0xFE, 0xFF,
        ];
        assert_eq!(file, expected);
    }

    #[test]
    fn no_sound_at_all_is_still_a_file() {
        let mut file = Vec::new();
        write(&mut file, 22_050, &[]).unwrap();
        assert_eq!(file.len(), 44);
        assert_eq!(file[4..8], [36, 0, 0, 0]);
        assert_eq!(file[24..28], 22_050u32.to_le_bytes());
        assert_eq!(file[40..44], [0, 0, 0, 0]);
    }
}
