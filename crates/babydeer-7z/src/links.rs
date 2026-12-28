//! Attributes of files, and symbolic links.
//!
//! Attributes are those of Windows. Programs for other systems set bit 15 and store
//! `st_mode` in the upper half.
//!
//! The data of a symbolic link is its target. Archives made on Windows contain the
//! [reparse point](https://learn.microsoft.com/openspecs/windows_protocols/ms-fscc/c8e77b37-3909-4fe6-a4ea-2b9d423b1ee4)
//! as the system returns it instead:
//!
//! ```text
//! tag (4) | length (2) | 0 (2)
//! position and length of the real name (2 + 2), of the name for people (2 + 2)
//! flags (4), absent in junctions
//! both names in UTF-16
//! ```

use babydeer_core::entry::EntryKind;

const READ_ONLY: u32 = 0x01;
const DIRECTORY: u32 = 0x10;
const ARCHIVE: u32 = 0x20;
const REPARSE_POINT: u32 = 0x400;
const UNIX: u32 = 0x8000;

const S_IFMT: u32 = 0o170_000;
const S_IFDIR: u32 = 0o040_000;
const S_IFREG: u32 = 0o100_000;
const S_IFLNK: u32 = 0o120_000;

/// Longer targets are not possible on any system.
pub const MAX_TARGET: u64 = 64 << 10;
/// Longer ones are unlikely if there is a doubt.
const MAX_DOUBTFUL_TARGET: usize = 1000;

/// The meaning of an attribute field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attributes {
    pub dos: u32,
    /// `st_mode` with the file type.
    pub mode: Option<u32>,
}

impl Attributes {
    pub fn new(value: u32) -> Self {
        // Windows uses bit 15 for something else.
        if value & UNIX != 0 && value >> 16 != 0 {
            Attributes {
                dos: value & (UNIX - 1),
                mode: Some(value >> 16),
            }
        } else {
            Attributes {
                dos: value,
                mode: None,
            }
        }
    }

    pub fn is_link(self) -> bool {
        match self.mode {
            Some(mode) => mode & S_IFMT == S_IFLNK,
            None => self.dos & REPARSE_POINT != 0,
        }
    }

    /// Device nodes, pipes and sockets.
    pub fn is_special(self) -> bool {
        self.mode
            .is_some_and(|mode| !matches!(mode & S_IFMT, 0 | S_IFDIR | S_IFREG | S_IFLNK))
    }
}

/// The attributes under which an entry is stored.
pub fn encode(kind: &EntryKind, mode: Option<u32>, dos: Option<u32>) -> u32 {
    let (file_type, default) = match kind {
        EntryKind::Directory => (S_IFDIR, 0o755),
        EntryKind::Symlink { .. } => (S_IFLNK, 0o777),
        _ => (S_IFREG, 0o644),
    };
    let own = if *kind == EntryKind::Directory {
        DIRECTORY
    } else {
        ARCHIVE
    };
    // The bits without a meaning here would turn the entry into something else.
    let dos = dos.map(|dos| dos & (UNIX - 1) & !(DIRECTORY | REPARSE_POINT));
    // Links are not possible without the type of the file.
    if mode.is_none() && !matches!(kind, EntryKind::Symlink { .. }) {
        return dos.unwrap_or(ARCHIVE & own) | (own & DIRECTORY);
    }
    let mode = mode.unwrap_or(default) & 0o7777;
    let read_only = if mode & 0o200 == 0 { READ_ONLY } else { 0 };
    dos.unwrap_or(0) | own | read_only | UNIX | (file_type | mode) << 16
}

/// The target of a link from its data. `None` if it is something else: Windows also marks
/// files that way whose content it keeps in a special place, for example in the cloud.
pub fn target(data: &[u8], attributes: Attributes) -> Option<String> {
    if attributes.mode.is_some() {
        let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
        return Some(String::from_utf8_lossy(&data[..end]).into_owned());
    }
    // Some programs store nothing but the target.
    let plain = || {
        let text = std::str::from_utf8(data).ok()?;
        let is_likely = data.len() <= MAX_DOUBTFUL_TARGET && !text.contains(char::is_control);
        is_likely.then(|| text.to_owned())
    };
    reparse_target(data).or_else(plain)
}

fn reparse_target(data: &[u8]) -> Option<String> {
    const SYMLINK: u32 = 0xa000_000c;
    const JUNCTION: u32 = 0xa000_0003;
    const LINUX: u32 = 0xa000_001d;
    let tag = u32::from_le_bytes(*data.first_chunk()?);
    let body = data.get(8..)?;
    let names = match tag {
        SYMLINK => body.get(12..)?,
        JUNCTION => body.get(8..)?,
        // A version number and the target as it is.
        LINUX => return String::from_utf8(body.get(4..)?.to_vec()).ok(),
        _ => return None,
    };
    let field = |at: usize| {
        let bytes = body.get(at..at + 2)?;
        Some(usize::from(u16::from_le_bytes(*bytes.first_chunk()?)))
    };
    let name = |at| {
        let start = field(at)?;
        let bytes = names.get(start..start + field(at + 2)?)?;
        let units = bytes.as_chunks::<2>().0.iter();
        let units: Vec<u16> = units.map(|&unit| u16::from_le_bytes(unit)).collect();
        Some(String::from_utf16_lossy(&units))
    };
    let target = match name(4) {
        Some(shown) if !shown.is_empty() => shown,
        _ => name(0)?,
    };
    let target = target.strip_prefix(r"\??\").unwrap_or(&target);
    Some(target.replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_modes_are_stored_in_the_upper_half() {
        let link = EntryKind::Symlink { target: "x".into() };
        for (kind, mode, dos, expected) in [
            (EntryKind::File, Some(0o644), None, 0x81a4_8020),
            (EntryKind::File, Some(0o555), None, 0x816d_8021),
            (EntryKind::Directory, Some(0o755), None, 0x41ed_8010),
            (link, None, None, 0xa1ff_8020),
            (EntryKind::File, None, Some(0x22), 0x22),
            (EntryKind::File, None, None, 0x20),
            (EntryKind::Directory, None, Some(0x2), 0x12),
            (EntryKind::Directory, None, None, 0x10),
        ] {
            assert_eq!(encode(&kind, mode, dos), expected, "{kind:?} {mode:?}");
        }
        let link = Attributes::new(0xa1ff_8020);
        assert!(link.is_link() && !link.is_special());
        assert_eq!(link.mode, Some(0o120_777));
        assert!(Attributes::new(0x420).is_link());
        assert!(!Attributes::new(0x8020).is_link());
        assert!(Attributes::new(0x1180_8020).is_special());
    }

    #[test]
    fn reparse_points_are_understood() {
        let build = |tag: u32, flags: &[u8], real: &str, shown: &str| {
            let utf16 =
                |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
            let (real, shown) = (utf16(real), utf16(shown));
            let mut body = Vec::new();
            for field in [0, real.len(), real.len(), shown.len()] {
                body.extend((field as u16).to_le_bytes());
            }
            body.extend(flags);
            body.extend(real);
            body.extend(shown);
            let mut data = tag.to_le_bytes().to_vec();
            data.extend((body.len() as u16).to_le_bytes());
            data.extend([0, 0]);
            data.extend(body);
            data
        };
        let target = |data: &[u8], attributes| target(data, Attributes::new(attributes));
        let windows = 0x420;
        let link = build(0xa000_000c, &[1, 0, 0, 0], r"..\b\one.txt", "");
        assert_eq!(target(&link, windows).unwrap(), "../b/one.txt");
        let junction = build(0xa000_0003, &[], r"\??\C:\Users", r"C:\Users");
        assert_eq!(target(&junction, windows).unwrap(), "C:/Users");
        assert_eq!(target(&junction[..20], windows), None, "cut off");
        assert_eq!(target(b"a/text1.txt", windows).unwrap(), "a/text1.txt");
        assert_eq!(target(b"a/b", 0xa1ff_8020).unwrap(), "a/b");
    }

    #[test]
    fn some_files_are_only_marked_as_links() {
        let windows = Attributes::new(0x420);
        let text = "words ".repeat(1000);
        for content in ["line\n".as_bytes(), text.as_bytes(), b"\x89PNG"] {
            assert_eq!(target(content, windows), None);
        }
    }
}
