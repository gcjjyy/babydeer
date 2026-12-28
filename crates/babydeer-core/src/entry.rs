//! What an archive contains.

use serde::Serialize;

use crate::time::Timestamp;

/// Attributes shared by entries being read and entries being written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Metadata {
    #[serde(flatten)]
    pub kind: EntryKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accessed: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<Timestamp>,
    /// Unix permission bits (`st_mode & 0o7777`, no file type).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unix_mode: Option<u32>,
    /// Windows/DOS `FILE_ATTRIBUTE_*` bits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dos_attributes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryKind {
    #[default]
    File,
    Directory,
    Symlink {
        /// Target exactly as stored; may be hostile.
        target: String,
    },
    /// Another name for an entry of the same archive.
    Hardlink {
        /// Path of the entry holding the data.
        target: String,
    },
    /// A file with the same content as an earlier entry, stored only once (RAR
    /// calls this a file reference). Unlike hard links, the files are separate
    /// after extraction.
    Copy {
        /// Path of the entry holding the data.
        target: String,
    },
    /// Device nodes, FIFOs, sockets, and marks that a file was deleted. Listed but
    /// never extracted.
    Special,
}

impl EntryKind {
    pub fn is_file(&self) -> bool {
        matches!(self, EntryKind::File)
    }

    pub fn is_dir(&self) -> bool {
        matches!(self, EntryKind::Directory)
    }

    /// The entry holding the data of a hard link or copy.
    pub fn data_source(&self) -> Option<&str> {
        match self {
            EntryKind::Hardlink { target } | EntryKind::Copy { target } => Some(target),
            _ => None,
        }
    }
}

/// One item of an opened archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// Position in [`crate::reader::ArchiveReader::entries`]; the stable way to
    /// refer to an entry because names may repeat.
    pub index: usize,
    /// `/`-separated name, without a trailing slash for directories. This is
    /// what the archive claims; it is *not* safe to use as a path.
    pub path: String,
    #[serde(flatten)]
    pub meta: Metadata,
    /// Unpacked size, if the format records it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Packed size; absent for members of a shared (solid) block.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "hex_crc")]
    pub crc32: Option<u32>,
    /// Human-readable method, e.g. `Deflate` or `LZMA2:24 BCJ`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub encrypted: bool,
    /// Name bytes as stored, when they were not Unicode. Lets a user interface
    /// re-decode names after the user picks another code page.
    #[serde(skip)]
    pub raw_path: Option<Vec<u8>>,
}

fn hex_crc<S: serde::Serializer>(crc: &Option<u32>, s: S) -> Result<S::Ok, S::Error> {
    match crc {
        Some(crc) => s.serialize_str(&format!("{crc:08x}")),
        None => s.serialize_none(),
    }
}

impl Entry {
    /// Last component of the path.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn is_dir(&self) -> bool {
        self.meta.kind.is_dir()
    }

    pub fn is_file(&self) -> bool {
        self.meta.kind.is_file()
    }
}

/// Facts about the archive as a whole.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ArchiveInfo {
    /// Format identifier such as `zip` or `tar.gz`.
    pub format: String,
    /// Extra detail for humans, e.g. `RAR 5` or `ZIP64`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Entries share compression state, so random access is slow.
    pub solid: bool,
    /// At least one entry is encrypted.
    pub encrypted: bool,
    /// Even the file list is encrypted.
    pub names_encrypted: bool,
    /// Code page used to decode non-Unicode names, if any were found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_encoding: Option<String>,
    /// Bytes in front of the archive data (self-extracting stub).
    #[serde(skip_serializing_if = "is_zero")]
    pub sfx_offset: u64,
    /// All files that make up the archive, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<std::path::PathBuf>,
    /// The structure was damaged and only partially recovered.
    pub damaged: bool,
    /// The file goes on behind the end of the archive. Nobody reads what is there, and a
    /// new version of the archive would not have it. Zeros do not count.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub trailing_data: bool,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_flat_and_omits_unknown_fields() {
        let entry = Entry {
            index: 3,
            path: "dir/한글.txt".into(),
            size: Some(5),
            crc32: Some(0xab),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&entry).unwrap(),
            serde_json::json!({
                "index": 3, "path": "dir/한글.txt", "type": "file",
                "size": 5, "crc32": "000000ab", "encrypted": false,
            })
        );
        assert_eq!(entry.name(), "한글.txt");
    }

    #[test]
    fn symlinks_expose_their_target() {
        let entry = Entry {
            meta: Metadata {
                kind: EntryKind::Symlink { target: "a".into() },
                ..Default::default()
            },
            ..Default::default()
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["type"], "symlink");
        assert_eq!(json["target"], "a");
    }
}
