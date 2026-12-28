//! Archives put together by hand, for things the official programs never do.

/// Collects bits, the first one at the top of a byte.
#[derive(Default)]
pub struct BitWriter {
    pub bytes: Vec<u8>,
    used: u32,
}

impl BitWriter {
    pub fn bits(&mut self, value: u64, count: u32) -> &mut Self {
        for i in (0..count).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if let Some(last) = self.bytes.last_mut() {
                *last |= ((value >> i & 1) as u8) << (7 - self.used % 8);
            }
            self.used += 1;
        }
        self
    }

    pub fn put_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.bits(byte.into(), 8);
        }
    }
}

/// A file with data that is packed already.
pub struct PackedFile {
    pub size: u32,
    pub solid: bool,
    pub data: Vec<u8>,
}

/// An archive of RAR 4 with files named after their number.
pub fn rar4(files: &[PackedFile]) -> Vec<u8> {
    let block = |kind: u8, flags: u16, fields: &[u8]| {
        let len = (7 + fields.len()) as u16;
        let header = [
            &[kind][..],
            &flags.to_le_bytes(),
            &len.to_le_bytes(),
            fields,
        ]
        .concat();
        let crc = crc32fast::hash(&header) as u16;
        [&crc.to_le_bytes()[..], &header].concat()
    };
    let mut archive = b"Rar!\x1a\x07\0".to_vec();
    archive.extend(block(0x73, 8, &[0; 6]));
    for (i, file) in files.iter().enumerate() {
        let name = i.to_string();
        let fields = [
            &(file.data.len() as u32).to_le_bytes()[..],
            &file.size.to_le_bytes(),
            // Unix, CRC-32, time, RAR 2.9, normal compression.
            &[3],
            &[0; 4],
            &[0; 4],
            &[29, 0x33],
            &(name.len() as u16).to_le_bytes(),
            &0o100_644u32.to_le_bytes(),
            name.as_bytes(),
        ]
        .concat();
        // Data follows, a dictionary of 4 MiB.
        let flags = 0x8000 | 6 << 5 | if file.solid { 0x10 } else { 0 };
        archive.extend(block(0x74, flags, &fields));
        archive.extend(&file.data);
    }
    archive.extend(block(0x7b, 0x4000, &[]));
    archive
}

/// A canonical Huffman code.
pub struct Code {
    pub lengths: Vec<u8>,
    codes: Vec<u64>,
}

impl Code {
    pub fn new(lengths: Vec<u8>) -> Self {
        let mut codes = vec![0; lengths.len()];
        let mut next = 0u64;
        for length in 1..=15u8 {
            next <<= 1;
            for (symbol, code) in codes.iter_mut().enumerate() {
                if lengths[symbol] == length {
                    *code = next;
                    next += 1;
                }
            }
        }
        Code { lengths, codes }
    }

    /// A code for `size` symbols, of which only those given are used.
    pub fn of(size: usize, used: &[(usize, u8)]) -> Self {
        let mut lengths = vec![0; size];
        for &(symbol, length) in used {
            lengths[symbol] = length;
        }
        Code::new(lengths)
    }

    pub fn put(&self, out: &mut BitWriter, symbol: usize) {
        assert_ne!(self.lengths[symbol], 0, "there is no code for {symbol}");
        out.bits(self.codes[symbol], self.lengths[symbol].into());
    }
}

/// Write the lengths of codes in the way of RAR 2.9 and later.
pub fn put_lengths(out: &mut BitWriter, codes: &[&Code]) {
    // Twelve codes of four bits and eight of five.
    let own = Code::new((0..20).map(|i| if i < 12 { 4 } else { 5 }).collect());
    for &length in &own.lengths {
        out.bits(length.into(), 4);
    }
    let lengths: Vec<u8> = codes.iter().flat_map(|c| c.lengths.clone()).collect();
    let mut rest = &lengths[..];
    while let Some(&length) = rest.first() {
        let zeros = rest.iter().take(138).take_while(|&&l| l == 0).count();
        if zeros >= 11 {
            own.put(out, 19);
            out.bits(zeros as u64 - 11, 7);
            rest = &rest[zeros..];
        } else {
            own.put(out, length.into());
            rest = &rest[1..];
        }
    }
}

/// A file for an archive of RAR 5.
pub struct NewFile {
    pub size: u64,
    /// Version, method and dictionary.
    pub method: u64,
    pub solid: bool,
    pub data: Vec<u8>,
}

/// An archive of RAR 5 with files named after their number.
pub fn rar5(files: &[NewFile]) -> Vec<u8> {
    let vint = |mut value: u64| {
        let mut bytes = Vec::new();
        while value > 0x7f {
            bytes.push(value as u8 | 0x80);
            value >>= 7;
        }
        bytes.push(value as u8);
        bytes
    };
    let block = |fields: &[u8]| {
        let sized = [&vint(fields.len() as u64), fields].concat();
        [&crc32fast::hash(&sized).to_le_bytes()[..], &sized].concat()
    };
    let mut archive = b"Rar!\x1a\x07\x01\0".to_vec();
    archive.extend(block(&[1, 0, 4]));
    for (i, file) in files.iter().enumerate() {
        let name = i.to_string();
        let fields = [
            // A file with data behind the header.
            &[2, 2][..],
            &vint(file.data.len() as u64),
            &[0],
            &vint(file.size),
            &vint(0o100_644),
            &vint(file.method | if file.solid { 0x40 } else { 0 }),
            // Unix.
            &[1, name.len() as u8],
            name.as_bytes(),
        ];
        archive.extend(block(&fields.concat()));
        archive.extend(&file.data);
    }
    archive.extend(block(&[5, 0, 0]));
    archive
}

/// Add a block of packed data in the way of RAR 5.
pub fn put_block(data: &mut Vec<u8>, bits: &BitWriter, has_tables: bool, is_last: bool) {
    let used = (bits.used + 7) % 8;
    let size = (bits.bytes.len() as u32).to_le_bytes();
    let [size @ .., 0] = size else {
        panic!("the block is too large");
    };
    let flags = u8::from(has_tables) << 7 | u8::from(is_last) << 6 | 2 << 3 | used as u8;
    let sum = size.iter().fold(0x5a ^ flags, |sum, byte| sum ^ byte);
    data.extend([flags, sum]);
    data.extend(size);
    data.extend(&bits.bytes);
}
