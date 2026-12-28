//! What a file is, judged by a look at its content.

/// Smaller data is packed without thinking about it.
const WORTH_A_LOOK: usize = 16 << 10;
/// How many places are looked at, and how much at each of them.
const PLACES: usize = 64;
const PLACE_LEN: usize = 1 << 10;

/// Programs for a kind of processor have a filter of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    General,
    X86,
    Arm64,
}

impl Class {
    /// Recognise programs and libraries by their header.
    pub fn of(data: &[u8]) -> Self {
        let machine = match data {
            // The position of the actual header stands in the one for MS-DOS.
            [b'M', b'Z', ..] => data.get(60..64).and_then(|at| {
                let at = u32::from_le_bytes(*at.first_chunk()?) as usize;
                let header = data.get(at..)?.first_chunk::<6>()?;
                let [b'P', b'E', 0, 0, machine @ ..] = header else {
                    return None;
                };
                match u16::from_le_bytes(*machine) {
                    0x014c | 0x8664 => Some(Class::X86),
                    0xaa64 => Some(Class::Arm64),
                    _ => None,
                }
            }),
            [0x7f, b'E', b'L', b'F', _, 1, ..] => match data.get(18..20) {
                Some([3 | 62, 0]) => Some(Class::X86),
                Some([183, 0]) => Some(Class::Arm64),
                _ => None,
            },
            // Mach-O for one processor, with 32 or 64 bits.
            [0xce | 0xcf, 0xfa, 0xed, 0xfe, cpu, 0, 0, 0 | 1, ..] => match cpu {
                7 => Some(Class::X86),
                12 if data[7] == 1 => Some(Class::Arm64),
                _ => None,
            },
            _ => None,
        };
        machine.unwrap_or(Class::General)
    }
}

/// Whether the data looks like noise, as compressed and encrypted data does.
///
/// Two things show that packing would pay off: bytes that are more frequent than
/// others, and groups of bytes that occur again nearby.
pub fn is_incompressible(data: &[u8]) -> bool {
    if data.len() < WORTH_A_LOOK {
        return false;
    }
    let mut counts = [0_u32; 256];
    let mut repeated = 0;
    let mut total = 0;
    let distance = data.len() / PLACES;
    for start in (0..PLACES).map(|place| place * distance) {
        let place = &data[start..data.len().min(start + PLACE_LEN.min(distance))];
        for &byte in place {
            counts[usize::from(byte)] += 1;
        }
        total += place.len();
        // Where something with this hash was seen last, plus one.
        let mut seen = [0_u16; 1024];
        for (at, group) in place.array_windows::<4>().enumerate() {
            let hash = (u32::from_le_bytes(*group).wrapping_mul(0x9e37_79b1) >> 22) as usize;
            let before = usize::from(seen[hash]);
            if before > 0 && place[before - 1..][..4] == *group {
                repeated += 1;
            }
            seen[hash] = at as u16 + 1;
        }
    }
    let total_f = total as f64;
    let entropy: f64 = counts
        .iter()
        .filter(|&&count| count > 0)
        .map(|&count| {
            let share = f64::from(count) / total_f;
            -share * share.log2()
        })
        .sum();
    // Even perfect noise does not reach 8 bits in a small sample: 0.18 are missing for
    // a kilobyte, 0.003 for 64.
    let missing = 255.0 / (2.0 * std::f64::consts::LN_2 * total_f);
    entropy + missing > 7.9 && repeated * 100 < total
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::*;

    #[test]
    fn noise_is_told_apart_from_everything_else() {
        let mut rng = Rng(5);
        let noise = rng.bytes(200_000);
        assert!(is_incompressible(&noise));
        assert!(is_incompressible(&noise[..WORTH_A_LOOK]));
        assert!(!is_incompressible(&noise[..WORTH_A_LOOK - 1]));
        assert!(!is_incompressible(&rng.text(200_000)));
        assert!(!is_incompressible(&[0; 200_000]));
        // Sound: the lower bytes are noise, the upper ones are not.
        let sound: Vec<u8> = noise
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .flat_map(|(i, pair)| {
                let wave = ((i as f64 / 50.0).sin() * 9000.0) as i16;
                (wave + i16::from(pair[0])).to_le_bytes()
            })
            .collect();
        assert!(!is_incompressible(&sound));
        // Noise in hexadecimal digits, and noise that repeats itself.
        let digits: Vec<u8> = noise
            .iter()
            .map(|b| b"0123456789abcdef"[usize::from(b & 15)])
            .collect();
        assert!(!is_incompressible(&digits));
        assert!(!is_incompressible(&noise[..500].repeat(400)));
        // A good part of the data being text is enough.
        let mut mixed = noise;
        mixed[60_000..100_000].copy_from_slice(&rng.text(40_000));
        assert!(!is_incompressible(&mixed));
    }

    #[test]
    fn programs_are_recognised() {
        let mut windows = vec![0; 200];
        windows[..2].copy_from_slice(b"MZ");
        windows[60] = 128;
        assert_eq!(Class::of(&windows), Class::General);
        windows[128..134].copy_from_slice(b"PE\0\0\x64\x86");
        assert_eq!(Class::of(&windows), Class::X86);
        windows[132..134].copy_from_slice(&0xaa64_u16.to_le_bytes());
        assert_eq!(Class::of(&windows), Class::Arm64);
        windows[60..64].fill(0xff);
        assert_eq!(Class::of(&windows), Class::General);

        let mut linux = b"\x7fELF\x02\x01\x01".to_vec();
        assert_eq!(Class::of(&linux), Class::General);
        linux.resize(64, 0);
        for (machine, class) in [(62, Class::X86), (183, Class::Arm64), (8, Class::General)] {
            linux[18] = machine;
            assert_eq!(Class::of(&linux), class);
        }
        let mac = |bits, cpu, flag| [bits, 0xfa, 0xed, 0xfe, cpu, 0, 0, flag, 3, 0, 0, 0];
        assert_eq!(Class::of(&mac(0xcf, 7, 1)), Class::X86);
        assert_eq!(Class::of(&mac(0xce, 7, 0)), Class::X86);
        assert_eq!(Class::of(&mac(0xcf, 12, 1)), Class::Arm64);
        assert_eq!(Class::of(&mac(0xce, 12, 0)), Class::General);
        assert_eq!(Class::of(b"text"), Class::General);
    }
}
