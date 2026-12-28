//! What a format implementation has to provide.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;

use crate::{
    charset::NameEncoding,
    ctx::Ctx,
    error::{Error, Result},
    origin::OriginMark,
    output::{Output, VolumeNaming},
    password::Passwords,
    reader::ArchiveReader,
    source::{SharedSource, SourceExt},
    writer::{ArchiveWriter, CreateOptions},
};

/// How many bytes of the beginning of a file are available to probes.
pub const PROBE_HEAD_LEN: usize = 64 * 1024;

/// Static description of a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FormatInfo {
    /// Stable identifier used on the command line, e.g. `zip` or `tar.gz`.
    pub id: &'static str,
    pub name: &'static str,
    /// Lower-case extensions without the leading dot, preferred one first.
    pub extensions: &'static [&'static str],
    pub mime_types: &'static [&'static str],
    /// `None` for formats that can only be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<WriteCaps>,
}

/// What a writer supports. User interfaces build their options from this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WriteCaps {
    /// Selectable methods, default first.
    pub methods: &'static [MethodInfo],
    /// Encryption schemes, default first; empty when unsupported.
    pub encryption: &'static [CipherInfo],
    pub encrypt_names: bool,
    /// Programs disagree about how other characters than those of ASCII become a key. The
    /// writer warns of such passwords with `password_not_ascii`.
    pub ascii_passwords: bool,
    pub solid: bool,
    pub volumes: bool,
    pub comment: bool,
    /// Without this the engine warns about symbolic links and leaves them out.
    pub symlinks: bool,
    /// Without this the engine passes hard links as files with their content.
    pub hardlinks: bool,
    /// Folders exist only as a part of the names of files. The writer leaves out those that
    /// are empty, with the warning `skipped_empty_folder`.
    pub loses_empty_folders: bool,
    /// Existing archives can be modified.
    pub edit: bool,
    /// `false` for bare streams such as `gz`, which hold exactly one file.
    pub multiple_entries: bool,
    /// Keys accepted in [`CreateOptions::extra`]; the engine refuses others.
    pub extra: &'static [ExtraInfo],
}

impl WriteCaps {
    pub const NONE: WriteCaps = WriteCaps {
        methods: &[],
        encryption: &[],
        encrypt_names: false,
        ascii_passwords: false,
        solid: false,
        volumes: false,
        comment: false,
        symlinks: false,
        hardlinks: false,
        loses_empty_folders: false,
        edit: false,
        multiple_entries: true,
        extra: &[],
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MethodInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// Whether [`CreateOptions::level`] makes a difference.
    pub levels: bool,
}

/// An encryption scheme. The constants are the ones formats may offer, so that the
/// same scheme is called the same everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CipherInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// Easy to break, and offered only because old programs know nothing else.
    pub weak: bool,
}

impl CipherInfo {
    pub const AES_256: CipherInfo = CipherInfo::strong("aes256", "AES-256");
    pub const AES_192: CipherInfo = CipherInfo::strong("aes192", "AES-192");
    pub const AES_128: CipherInfo = CipherInfo::strong("aes128", "AES-128");
    pub const LEA_256: CipherInfo = CipherInfo::strong("lea256", "LEA-256");
    pub const LEA_128: CipherInfo = CipherInfo::strong("lea128", "LEA-128");
    pub const ZIP_CRYPTO: CipherInfo = CipherInfo {
        id: "zipcrypto",
        name: "ZipCrypto",
        weak: true,
    };

    const fn strong(id: &'static str, name: &'static str) -> CipherInfo {
        CipherInfo {
            id,
            name,
            weak: false,
        }
    }
}

/// An expert option of a format, e.g. `dictionary`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExtraInfo {
    /// Front ends have a name and an explanation in all languages for the known ones,
    /// `formats.<key>` and `formats.<key>Hint`.
    pub key: &'static str,
    /// Which values it takes, the same in all languages: `64k-1g`, `zip|pieces`.
    pub values: &'static str,
    /// What it does and what the values mean, in English.
    pub description: &'static str,
}

/// How sure a probe is that it understands a file. Higher wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Confidence(u8);

impl Confidence {
    /// Only the file name suggests the format; the content was not conclusive.
    pub const NAME_ONLY: Confidence = Confidence(10);
    /// A short or ambiguous signature.
    pub const WEAK: Confidence = Confidence(40);
    /// A good signature.
    pub const STRONG: Confidence = Confidence(80);
    /// A signature plus further validated structure.
    pub const CERTAIN: Confidence = Confidence(100);
}

/// What probes may look at.
pub struct Probe<'a> {
    /// The first [`PROBE_HEAD_LEN`] bytes, or the whole file if it is shorter.
    pub head: &'a [u8],
    pub source: &'a SharedSource,
    /// Lower-cased file name, empty when unknown.
    pub name: &'a str,
}

impl fmt::Debug for Probe<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Probe")
            .field("name", &self.name)
            .field("size", &self.source.size())
            .finish_non_exhaustive()
    }
}

impl Probe<'_> {
    pub fn starts_with(&self, magic: &[u8]) -> bool {
        self.head.starts_with(magic)
    }

    pub fn has_at(&self, offset: usize, magic: &[u8]) -> bool {
        self.head
            .get(offset..)
            .is_some_and(|tail| tail.starts_with(magic))
    }

    /// Whether the file name ends in `.ext` for one of the extensions.
    pub fn has_extension(&self, extensions: &[&str]) -> bool {
        extensions.iter().any(|ext| {
            self.name
                .strip_suffix(ext)
                .is_some_and(|stem| stem.ends_with('.'))
        })
    }

    /// The last `len` bytes of the file (fewer for short files).
    pub fn tail(&self, len: usize) -> Result<Vec<u8>> {
        let start = self.source.size().saturating_sub(len as u64);
        self.source.read_up_to_at(start, len)
    }
}

/// An archive to be opened.
#[derive(Debug, Clone)]
pub struct Input {
    pub source: SharedSource,
    /// Only for finding the other parts of a multi-volume archive. The file may
    /// contain more than `source` (self-extracting programs) or less (split
    /// archives), so never read it instead.
    pub path: Option<PathBuf>,
    /// File name for display and for deriving the name of single-file streams.
    pub name: String,
    /// Set if the archive was downloaded; everything extracted from it gets the
    /// same mark. Pass on the mark of the outer archive when opening one that is
    /// nested in it.
    pub origin: Option<OriginMark>,
}

impl Input {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        Ok(Input {
            source: crate::source::FileSource::shared(path)?,
            path: Some(path.to_path_buf()),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            origin: OriginMark::of(path),
        })
    }

    pub fn from_source(source: SharedSource, name: impl Into<String>) -> Self {
        Input {
            source,
            path: None,
            name: name.into(),
            origin: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub passwords: Arc<Passwords>,
    /// How to decode names that are not marked as Unicode.
    pub encoding: NameEncoding,
    /// Language tag of the user (`ko`, `ja-JP`...), a hint for code page
    /// detection.
    pub locale: Option<String>,
    /// Salvage what is possible from damaged archives instead of failing.
    pub lenient: bool,
    /// Do not decompress a stream (tar.gz) just to list it; `Archive::entries`
    /// stays incomplete until `Archive::list` or an extraction has run.
    ///
    /// Archives with encrypted files are always listed, because passwords are
    /// checked before anything is extracted.
    pub defer_listing: bool,
}

/// A format plug-in.
pub trait FormatHandler: Send + Sync {
    /// All formats served by this handler (a family like tar has several).
    fn formats(&self) -> &'static [FormatInfo];

    /// Decide from content and name whether the file is one of ours, and which.
    /// Must be cheap, must not panic on garbage.
    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)>;

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>>;

    /// Start writing a new archive.
    fn create(
        &self,
        format: &'static FormatInfo,
        _output: Output,
        _options: &CreateOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        Err(Error::unsupported_operation(format!(
            "creating {} archives is not supported",
            format.name
        )))
    }

    /// Byte sequences that start an archive of this format, used to find the
    /// archive inside a self-extracting program.
    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[]
    }

    /// How many bytes come before the [`embedded_magic`](Self::embedded_magic), for
    /// formats whose archives start with something variable.
    fn embedded_magic_offset(&self) -> usize {
        0
    }

    /// If `path` is a later part of a multi-volume set of this format, the path
    /// of the part that has to be opened instead.
    fn first_volume(&self, _path: &Path) -> Option<PathBuf> {
        None
    }

    /// File name of volume `index` (0-based) out of `count`. `path` is the name
    /// the user chose. The default is `name.ext.001`.
    fn volume_name(&self, path: &Path, index: u32, _count: u32) -> PathBuf {
        numbered_volume_name(path, index)
    }

    /// Other names than those of [`volume_name`](Self::volume_name), if the format
    /// knows them and `options` ask for them.
    fn volume_naming(&self, _options: &CreateOptions) -> Option<VolumeNaming> {
        None
    }
}

/// `archive.7z` → `archive.7z.001`, `archive.7z.002`, ...
pub fn numbered_volume_name(path: &Path, index: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{:03}", index + 1));
    PathBuf::from(name)
}

/// The volumes of a self-extracting archive: `setup.exe`, `setup.exe.002`, ... The first
/// one can be started like this, and after renaming it to `setup.exe.001` every program
/// that knows numbered parts finds them all.
pub fn program_volume_name(path: &Path, index: u32) -> PathBuf {
    match index {
        0 => path.to_owned(),
        _ => numbered_volume_name(path, index),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_helpers() {
        let source: SharedSource = Arc::new(b"PK\x03\x04rest".to_vec());
        let probe = Probe {
            head: b"PK\x03\x04rest",
            source: &source,
            name: "my.archive.tar.gz",
        };
        assert!(probe.starts_with(b"PK"));
        assert!(probe.has_at(4, b"re"));
        assert!(!probe.has_at(100, b"re"));
        assert!(probe.has_extension(&["tar.gz"]));
        assert!(probe.has_extension(&["zip", "gz"]));
        assert!(!probe.has_extension(&["z"]));
        assert_eq!(probe.tail(4).unwrap(), b"rest");
        assert_eq!(probe.tail(400).unwrap().len(), 8);
    }

    #[test]
    fn default_volume_names() {
        assert_eq!(
            numbered_volume_name(Path::new("/a/b.7z"), 0),
            Path::new("/a/b.7z.001")
        );
        assert_eq!(
            numbered_volume_name(Path::new("b.7z"), 999),
            Path::new("b.7z.1000")
        );
    }

    #[test]
    fn confidence_is_ordered() {
        assert!(Confidence::NAME_ONLY < Confidence::WEAK);
        assert!(Confidence::WEAK < Confidence::STRONG);
        assert!(Confidence::STRONG < Confidence::CERTAIN);
    }
}
