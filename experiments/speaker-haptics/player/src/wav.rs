//! Mono 48000 Hz 32-bit float WAV files with a 44-byte header, which is what
//! `lab.py` writes and the only kind the experiment uses.

use crate::Result;

pub const RATE: u32 = 48_000;

/// Reads the samples. Refuses any other header, and any sample above 1.0.
pub fn parse(bytes: &[u8]) -> Result<Vec<f32>> {
    let (head, data) = bytes.split_at_checked(44).unwrap_or_default();
    // The RIFF size aside, only the data size differs from file to file.
    let size = (data.len() as u32).to_le_bytes();
    if head.get(8..) != Some(&[&encode(&[])[8..40], &size].concat()[..]) {
        return Err(
            "The WAV file must be mono, 48000 Hz, 32-bit float, with no extra chunks.".into()
        );
    }
    let samples: Vec<f32> = data.as_chunks().0.iter().map(|&b| f32::from_le_bytes(b)).collect();
    // `all` is false for NaN too.
    if samples.is_empty() || !samples.iter().all(|s| s.abs() <= 1.0) {
        return Err("The WAV file is empty or has a sample above 1.0.".into());
    }
    Ok(samples)
}

pub fn encode(samples: &[f32]) -> Vec<u8> {
    let size = samples.len() as u32 * 4;
    // Format tag 3 is float. Then one channel, and 4 bytes and 32 bits a sample.
    let numbers = [36 + size, 16, 3 | 1 << 16, RATE, RATE * 4, 4 | 32 << 16, size];
    let [riff, length, kind, rate, per_second, sample, data] = numbers.map(u32::to_le_bytes);
    let head = [*b"RIFF", riff, *b"WAVE", *b"fmt ", length, kind, rate, per_second, sample];
    let samples = samples.iter().flat_map(|s| s.to_le_bytes());
    head.into_iter().chain([*b"data", data]).flatten().chain(samples).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_format_and_level() {
        let mut wav = encode(&[0.0, 0.5, -1.0]);
        assert_eq!(parse(&wav).unwrap(), [0.0, 0.5, -1.0]);
        assert!(parse(&encode(&[1.001])).is_err() && parse(&encode(&[f32::NAN])).is_err());
        wav[22] = 2;
        assert!(parse(&wav).is_err());
    }
}
