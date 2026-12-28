//! The methods a 7z archive can refer to.
//!
//! Their numbers are listed in `Methods.txt` of the LZMA SDK. The compressors added
//! by [7-Zip-zstd](https://github.com/mcmilk/7-Zip-zstd) are documented there.

use babydeer_core::{Error, Result};

use crate::{
    FULL,
    header::{Coder, Shape},
};

pub const COPY: u64 = 0x00;
pub const DELTA: u64 = 0x03;
pub const BCJ_X86: u64 = 0x04;
pub const PPC: u64 = 0x05;
pub const IA64: u64 = 0x06;
pub const ARM: u64 = 0x07;
pub const ARM_THUMB: u64 = 0x08;
pub const SPARC: u64 = 0x09;
pub const ARM64: u64 = 0x0a;
pub const RISCV: u64 = 0x0b;
pub const LZMA2: u64 = 0x21;
pub const SWAP2: u64 = 0x02_0302;
pub const SWAP4: u64 = 0x02_0304;
pub const LZMA: u64 = 0x03_0101;
/// The branch filters have a second, older number, which is the one written.
pub const OLD_BCJ_X86: u64 = 0x0303_0103;
pub const BCJ2: u64 = 0x0303_011b;
pub const OLD_PPC: u64 = 0x0303_0205;
pub const OLD_IA64: u64 = 0x0303_0401;
pub const OLD_ARM: u64 = 0x0303_0501;
pub const OLD_ARM_THUMB: u64 = 0x0303_0701;
pub const OLD_SPARC: u64 = 0x0303_0805;
pub const PPMD: u64 = 0x03_0401;
pub const DEFLATE: u64 = 0x04_0108;
pub const DEFLATE64: u64 = 0x04_0109;
pub const BZIP2: u64 = 0x04_0202;
pub const ZSTD: u64 = 0x04f7_1101;
pub const BROTLI: u64 = 0x04f7_1102;
pub const LZ4: u64 = 0x04f7_1104;
pub const LZ5: u64 = 0x04f7_1105;
pub const LIZARD: u64 = 0x04f7_1106;
pub const AES: u64 = 0x06f1_0701;

impl Coder {
    /// Properties that have to have a certain length.
    fn fixed<const N: usize>(&self) -> Result<[u8; N]> {
        <[u8; N]>::try_from(&*self.properties).map_err(|_| {
            Error::corrupt(format!(
                "the parameters of the {} data are damaged",
                name(self.method)
            ))
        })
    }

    /// The byte with the coding parameters, and the size of the dictionary.
    pub fn lzma(&self) -> Result<(u8, u32)> {
        let [props, dictionary @ ..] = self.fixed::<5>()?;
        Ok((props, u32::from_le_bytes(dictionary)))
    }

    /// The size of the dictionary.
    pub fn lzma2(&self) -> Result<u32> {
        let [code] = self.fixed()?;
        lzma2_dictionary(code)
            .ok_or_else(|| Error::corrupt("the parameters of the LZMA2 data are damaged"))
    }

    /// Order of the model and the memory for it.
    pub fn ppmd(&self) -> Result<(u8, u32)> {
        let [order, memory @ ..] = self.fixed::<5>()?;
        Ok((order, u32::from_le_bytes(memory)))
    }

    /// Distance between the bytes that are subtracted from each other.
    pub fn delta(&self) -> Result<usize> {
        let [distance] = self.fixed()?;
        Ok(usize::from(distance) + 1)
    }

    /// The address at which a branch filter begins, usually zero.
    pub fn start_address(&self) -> Result<u32> {
        if self.properties.is_empty() {
            return Ok(0);
        }
        self.fixed().map(u32::from_le_bytes)
    }

    /// Memory needed for unpacking `size` bytes.
    pub fn memory(&self, size: u64) -> Result<u64> {
        // Nothing can refer further back than to the beginning.
        let window = |dictionary: u32| u64::from(dictionary).min(size);
        Ok(match self.method {
            LZMA => window(self.lzma()?.1),
            LZMA2 => window(self.lzma2()?),
            PPMD => u64::from(self.ppmd()?.1),
            // Nine times 100,000 bytes, and four for the position of each.
            BZIP2 => 5 << 20,
            // The largest window.
            BROTLI => 18 << 20,
            // Three blocks of the largest size.
            LZ4 => 13 << 20,
            _ => 0,
        })
    }
}

/// Sizes of the form 2^n and 3 * 2^n, or 4 GiB.
pub fn lzma2_dictionary(code: u8) -> Option<u32> {
    match code {
        0..40 => Some((2 | u32::from(code & 1)) << (code / 2 + 11)),
        40 => Some(u32::MAX),
        _ => None,
    }
}

fn name(method: u64) -> String {
    let name = match method {
        COPY => "Store",
        DELTA => "Delta",
        BCJ_X86 | OLD_BCJ_X86 => "BCJ",
        PPC | OLD_PPC => "PPC",
        IA64 | OLD_IA64 => "IA64",
        ARM | OLD_ARM => "ARM",
        ARM_THUMB | OLD_ARM_THUMB => "ARMT",
        SPARC | OLD_SPARC => "SPARC",
        ARM64 => "ARM64",
        RISCV => "RISCV",
        LZMA => "LZMA",
        LZMA2 => "LZMA2",
        SWAP2 => "Swap2",
        SWAP4 => "Swap4",
        BCJ2 => "BCJ2",
        PPMD => "PPMd",
        DEFLATE => "Deflate",
        DEFLATE64 => "Deflate64",
        BZIP2 => "BZip2",
        ZSTD => "Zstandard",
        BROTLI => "Brotli",
        LZ4 => "LZ4",
        LZ5 => "LZ5",
        LIZARD => "Lizard",
        AES => "AES-256",
        _ => return format!("method {method:X}"),
    };
    name.to_owned()
}

pub fn is_supported(method: u64) -> bool {
    matches!(method, COPY | LZMA | LZMA2 | PPMD | BZIP2 | DEFLATE | AES)
        || FULL && matches!(method, DEFLATE64 | ZSTD | BROTLI | LZ4)
        || is_filter(method)
}

/// Methods that change data to make it easier to compress.
pub fn is_filter(method: u64) -> bool {
    matches!(
        method,
        DELTA | BCJ2 | SWAP2 | SWAP4 | BCJ_X86 | PPC | IA64 | ARM | ARM_THUMB | SPARC
    ) || matches!(
        method,
        ARM64 | RISCV | OLD_BCJ_X86 | OLD_PPC | OLD_IA64 | OLD_ARM | OLD_ARM_THUMB | OLD_SPARC
    )
}

/// The error for a method we have no decoder for.
pub fn unsupported(method: u64) -> Error {
    Error::unsupported_method(format!("{} is not supported", name(method)))
}

/// `24` for 2^24, otherwise a number of KiB or MiB.
fn size_label(size: u32) -> String {
    if size.is_power_of_two() {
        size.trailing_zeros().to_string()
    } else if size.is_multiple_of(1 << 20) {
        format!("{}m", size >> 20)
    } else {
        format!("{}k", size >> 10)
    }
}

fn label(coder: &Coder) -> String {
    let name = name(coder.method);
    // Names are wanted for archives with damaged parameters, too.
    let detail = match coder.method {
        LZMA => coder.lzma().map(|(_, size)| size_label(size)),
        LZMA2 => coder.lzma2().map(size_label),
        PPMD => coder
            .ppmd()
            .map(|(order, memory)| format!("o{order}:mem{}", size_label(memory))),
        DELTA => coder.delta().map(|distance| distance.to_string()),
        _ => return name,
    };
    detail.map_or(name.clone(), |detail| format!("{name}:{detail}"))
}

/// All methods of a folder for people: compressor, filters, encryption.
pub fn describe(shape: &Shape) -> String {
    let rank = |method| match method {
        AES => 2,
        method if is_filter(method) => 1,
        _ => 0,
    };
    let mut coders: Vec<&Coder> = Vec::new();
    for index in shape.chain() {
        let coder = &shape.coders[index];
        // The side streams of BCJ2 use the same methods with other parameters.
        if !coders.iter().any(|c| c.method == coder.method) {
            coders.push(coder);
        }
    }
    coders.sort_by_key(|coder| rank(coder.method));
    let labels: Vec<_> = coders.into_iter().map(label).collect();
    labels.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::Parser;

    #[test]
    fn methods_are_described_for_people() {
        let describe = |bytes: &[u8]| {
            describe(&Shape::parse(&mut Parser::new(bytes)).expect("a valid description"))
        };
        assert_eq!(describe(&[1, 0x21, 0x21, 1, 24]), "LZMA2:24");
        assert_eq!(
            describe(&[2, 0x21, 0x21, 1, 23, 4, 3, 3, 1, 3, 1, 0]),
            "LZMA2:12m BCJ"
        );
        let ppmd = [1, 0x23, 3, 4, 1, 5, 6, 0, 0, 0, 1];
        assert_eq!(describe(&ppmd), "PPMd:o6:mem24");
        assert_eq!(describe(&[1, 0x21, 3, 1, 3]), "Delta:4");
        assert_eq!(describe(&[1, 2, 0x12, 0x34]), "method 1234");
        // Damaged parameters
        assert_eq!(describe(&[1, 0x21, 0x21, 1, 77]), "LZMA2");
    }

    #[test]
    fn dictionary_sizes_are_known() {
        assert_eq!(lzma2_dictionary(0), Some(4096));
        assert_eq!(lzma2_dictionary(1), Some(6144));
        assert_eq!(lzma2_dictionary(24), Some(16 << 20));
        assert_eq!(lzma2_dictionary(39), Some(3 << 30));
        assert_eq!(lzma2_dictionary(40), Some(u32::MAX));
        assert_eq!(lzma2_dictionary(41), None);
    }
}
