//! The records an EGG archive is made of, see the [crate] documentation.

use babydeer_codecs::winzip_aes::KeySize;

/// The numbers that start the records.
pub mod magic {
    /// "EGGA"
    pub const ARCHIVE: u32 = 0x4147_4745;
    pub const FILE: u32 = 0x0a85_90e3;
    pub const BLOCK: u32 = 0x02b5_0c13;
    pub const END: u32 = 0x08e2_8222;
    pub const NAME: u32 = 0x0a85_91ac;
    pub const COMMENT: u32 = 0x04c6_3672;
    pub const WINDOWS_INFO: u32 = 0x2c86_950b;
    pub const POSIX_INFO: u32 = 0x1ee9_22e5;
    pub const ENCRYPT: u32 = 0x08d1_470f;
    pub const SPLIT: u32 = 0x24f5_a262;
    pub const SOLID: u32 = 0x24e5_a060;
    pub const DUMMY: u32 = 0x0746_3307;
    pub const SKIP: u32 = 0xffff_0000;
    pub const GLOBAL_ENCRYPT: u32 = 0x08d1_44a8;

    pub fn is_known(magic: u32) -> bool {
        matches!(
            magic,
            ARCHIVE
                | FILE
                | BLOCK
                | END
                | NAME
                | COMMENT
                | WINDOWS_INFO
                | POSIX_INFO
                | ENCRYPT
                | SPLIT
                | SOLID
                | DUMMY
                | SKIP
                | GLOBAL_ENCRYPT
        )
    }
}

/// The only version there is.
pub const VERSION: u16 = 0x0100;

/// Length of a record without data: magic number, flags and size.
pub const RECORD_LEN: usize = 7;
/// Length of FILE after its magic number.
pub const FILE_LEN: usize = 12;
/// Length of BLOCK after its magic number.
pub const BLOCK_LEN: usize = 14;

/// Flag of all records: the size has four bytes instead of two.
pub const LONG_SIZE: u8 = 0x01;
/// Flag of names and comments.
pub const TEXT_ENCRYPTED: u8 = 0x04;
/// Flag of names and comments: the text is not UTF-8. In names, the number of the
/// code page comes first.
pub const TEXT_LEGACY: u8 = 0x08;
/// Flag of names: the number of the entry holding the path of the folder follows.
pub const NAME_RELATIVE: u8 = 0x10;

/// Longest data that fits into a record without [`LONG_SIZE`], which ALZip never
/// writes.
pub const DATA_MAX: usize = 0xffff;

/// A record with flags and size, which are the ones that hold `data`.
pub fn record(number: u32, data: &[u8]) -> Vec<u8> {
    debug_assert!(data.len() <= DATA_MAX, "checked by the caller");
    let mut record = Vec::with_capacity(RECORD_LEN + data.len());
    record.extend(number.to_le_bytes());
    record.push(0);
    record.extend((data.len() as u16).to_le_bytes());
    record.extend(data);
    record
}

/// Attributes in WINDOWS_INFO.
pub mod attribute {
    pub const READ_ONLY: u8 = 0x01;
    pub const HIDDEN: u8 = 0x02;
    pub const SYSTEM: u8 = 0x04;
    pub const LINK: u8 = 0x08;
    pub const DIRECTORY: u8 = 0x80;

    /// (bit in EGG, `FILE_ATTRIBUTE_*` of Windows)
    const WINDOWS: [(u8, u32); 5] = [
        (READ_ONLY, 0x1),
        (HIDDEN, 0x2),
        (SYSTEM, 0x4),
        (LINK, 0x400),
        (DIRECTORY, 0x10),
    ];

    pub fn to_windows(attributes: u8) -> u32 {
        let set = |(bit, _): &&(u8, u32)| attributes & bit != 0;
        WINDOWS.iter().filter(set).map(|(_, value)| value).sum()
    }

    /// Links are left out because their content is stored instead.
    pub fn from_windows(attributes: u32) -> u8 {
        let set = |(bit, value): &&(u8, u32)| attributes & value != 0 && *bit != LINK;
        WINDOWS.iter().filter(set).map(|(bit, _)| bit).sum()
    }
}

/// How the data of a block is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Store = 0,
    Deflate = 1,
    Bzip2 = 2,
    Azo = 3,
    Lzma = 4,
}

impl Method {
    pub fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Method::Store,
            1 => Method::Deflate,
            2 => Method::Bzip2,
            3 => Method::Azo,
            4 => Method::Lzma,
            _ => return None,
        })
    }

    /// The method a user calls by this identifier.
    pub fn for_label(label: &str) -> Option<Self> {
        let all = [Method::Store, Method::Deflate, Method::Bzip2, Method::Lzma];
        all.into_iter()
            .find(|m| label.eq_ignore_ascii_case(m.name()))
    }

    pub fn name(self) -> &'static str {
        match self {
            Method::Store => "Store",
            Method::Deflate => "Deflate",
            Method::Bzip2 => "BZip2",
            Method::Azo => "AZO",
            Method::Lzma => "LZMA",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cipher {
    ZipCrypto = 0,
    Aes128 = 1,
    Aes256 = 2,
    Lea128 = 5,
    Lea256 = 6,
}

impl Cipher {
    pub fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Cipher::ZipCrypto,
            1 => Cipher::Aes128,
            2 => Cipher::Aes256,
            5 => Cipher::Lea128,
            6 => Cipher::Lea256,
            _ => return None,
        })
    }

    /// The cipher a user calls by this identifier, like `aes256`.
    pub fn for_label(label: &str) -> Option<Self> {
        let all = [
            Cipher::ZipCrypto,
            Cipher::Aes128,
            Cipher::Aes256,
            Cipher::Lea128,
            Cipher::Lea256,
        ];
        let label = label.replace('-', "");
        let called = |c: &Cipher| label.eq_ignore_ascii_case(&c.name().replace('-', ""));
        all.into_iter().find(called)
    }

    pub fn name(self) -> &'static str {
        match self {
            Cipher::ZipCrypto => "ZipCrypto",
            Cipher::Aes128 => "AES-128",
            Cipher::Aes256 => "AES-256",
            Cipher::Lea128 => "LEA-128",
            Cipher::Lea256 => "LEA-256",
        }
    }

    /// `None` for ZipCrypto, whose key comes from the password alone.
    pub fn key_size(self) -> Option<KeySize> {
        match self {
            Cipher::ZipCrypto => None,
            Cipher::Aes128 | Cipher::Lea128 => Some(KeySize::Bits128),
            Cipher::Aes256 | Cipher::Lea256 => Some(KeySize::Bits256),
        }
    }

    /// Length of what follows the number of the cipher in ENCRYPT.
    pub fn header_len(self) -> usize {
        match self.key_size() {
            // Twelve bytes in front of the data and the CRC-32 of the file.
            None => 16,
            Some(size) => size.overhead(),
        }
    }
}
