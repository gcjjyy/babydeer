//! A quick guess whether compressing data is a waste of time.
//!
//! Photos, music, videos and archives are compressed already. Trying it once more
//! takes as long as compressing the same amount of text and gains next to nothing.
//! In such data all bytes are about equally frequent, which small samples show, and
//! strings do not repeat, which takes one quick look at everything. The latter is only
//! necessary if the former did not give the answer.

/// Length of a sample.
const SAMPLE: usize = 2 << 10;
/// Number of samples.
const SAMPLES: usize = 32;

/// Whether Deflate would make `data` smaller by at most one or two percent.
///
/// Instead of something large the caller may pass 32 samples of 2 KiB each, taken
/// from all parts of it.
pub fn looks_incompressible(data: &[u8]) -> bool {
    if data.len() < 2 * SAMPLE {
        return false;
    }
    let parts = data.chunks_exact((data.len() / SAMPLES).max(SAMPLE));
    // A small part that is different, such as the header of a photo, does not matter.
    let mut exceptions = parts.len() / SAMPLES;
    let mut total = [0; 256];
    for part in parts {
        let sample = &part[(part.len() - SAMPLE) / 2..][..SAMPLE];
        let mut counts = [0; 256];
        for &byte in sample {
            counts[usize::from(byte)] += 1;
        }
        if unevenness(&counts) > 150 {
            if exceptions == 0 {
                return false;
            }
            exceptions -= 1;
            continue;
        }
        for (sum, count) in total.iter_mut().zip(counts) {
            *sum += count;
        }
    }
    unevenness(&total) < 100 && !repeats_itself(data)
}

/// How far a distribution is from an even one, in thousandths: the mean square of the
/// deviations of all frequencies from their mean, relative to that mean. What random
/// data of this length would have is subtracted.
///
/// A value of 100 means that a perfect code for single bytes saves 0.9 percent.
fn unevenness(counts: &[u32; 256]) -> i64 {
    let total: i64 = counts.iter().map(|&n| i64::from(n)).sum();
    let squares: i64 = counts.iter().map(|&n| i64::from(n) * i64::from(n)).sum();
    (256 * squares - total * total - 256 * total) * 1000 / (total * total).max(1)
}

/// Whether more than a few percent of the data were there before, mostly within the
/// last 256 KiB.
///
/// Remembers one string of eight bytes in 64. Which ones depends only on the string,
/// so the same are chosen again when they come back.
fn repeats_itself(data: &[u8]) -> bool {
    let mut last = [0u64; 4096];
    let mut chosen = 0;
    let mut repeated = 0;
    for bytes in data.array_windows() {
        let string = u64::from_le_bytes(*bytes);
        let hash = string.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        if hash >> 58 == 0 {
            let place = (hash >> 46) as usize % last.len();
            repeated += usize::from(last[place] == string);
            last[place] = string;
            chosen += 1;
        }
    }
    repeated * 32 > chosen
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{Compression, write::DeflateEncoder};

    use super::*;

    fn noise(len: usize) -> Vec<u8> {
        let mut state = 1u64;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (state >> 56) as u8
        })
        .take(len)
        .collect()
    }

    fn text(len: usize) -> Vec<u8> {
        noise(len)
            .iter()
            .map(|b| b"etaoin shrdlu\n"[usize::from(b % 14)])
            .collect()
    }

    #[test]
    fn noise_and_packed_data_are_recognised() {
        for len in [5000, 100_000, 1 << 20] {
            assert!(looks_incompressible(&noise(len)), "{len}");
        }
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::new(6));
        encoder.write_all(&text(1 << 20)).unwrap();
        assert!(looks_incompressible(&encoder.finish().unwrap()));
    }

    #[test]
    fn everything_else_is_worth_a_try() {
        assert!(!looks_incompressible(&text(100_000)));
        assert!(!looks_incompressible(&vec![0; 100_000]));
        assert!(!looks_incompressible(&noise(100)));
        // Every byte occurs equally often, but in the same order again and again.
        let cycle: Vec<u8> = (0..100_000).map(|n| (n * 7) as u8).collect();
        assert!(!looks_incompressible(&cycle));
        // Noise, but the same again and again.
        assert!(!looks_incompressible(&noise(20_000).repeat(5)));
        // One bit of eight is always the same.
        let ascii: Vec<u8> = noise(100_000).iter().map(|b| b & 0x7f).collect();
        assert!(!looks_incompressible(&ascii));
    }

    #[test]
    fn a_header_is_tolerated_but_not_a_mixture() {
        let mut data = noise(1 << 20);
        data[..20_000].copy_from_slice(&text(20_000));
        assert!(looks_incompressible(&data));
        data[..120_000].copy_from_slice(&text(120_000));
        assert!(!looks_incompressible(&data));
    }
}
