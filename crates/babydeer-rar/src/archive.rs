//! What an archive consists of, in a form common to both container formats.

use std::{ops::Range, path::PathBuf};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, ErrorCode, Metadata, Result, charset::NameDecoder,
    format::OpenOptions, source::SharedSource,
};

use crate::crypto::{Kdf5, Legacy};

/// One file of a multi-volume archive.
#[derive(Debug)]
pub(crate) struct Volume {
    pub path: Option<PathBuf>,
    pub source: SharedSource,
}

/// How data was compressed, named after the first version of RAR that can unpack
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Codec {
    Rar15,
    Rar20,
    Rar29,
    Rar50,
    /// Like `Rar50` with room for larger distances.
    Rar70,
    Unknown(u8),
}

impl Codec {
    /// How much memory a file may turn out to need when a part of it has been
    /// unpacked already.
    pub fn late_memory(self) -> u64 {
        match self {
            // The largest model for PPMd, which can begin anywhere.
            Codec::Rar29 => 256 << 20,
            _ => 0,
        }
    }
}

/// Checksums of the unpacked data of a file or, if the file goes on in the next
/// volume, of the packed data in this one.
#[derive(Debug, Clone, Default)]
pub(crate) struct Check {
    pub crc32: Option<u32>,
    pub blake2sp: Option<Box<[u8; 32]>>,
    pub short: Option<ShortCheck>,
    /// The other checksums were changed with a key.
    pub keyed: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ShortCheck {
    /// The rolling sum of DOS RAR before 1.5.
    Rolling(u16),
    /// Comments of old versions have only the lower half of a CRC-32.
    Crc(u16),
}

#[derive(Debug, Clone)]
pub(crate) struct Crypt5 {
    pub kdf: Kdf5,
    pub iv: [u8; 16],
    /// Tells whether the password is correct.
    pub check: Option<[u8; 8]>,
}

#[derive(Debug, Clone, Default)]
pub(crate) enum Encryption {
    #[default]
    None,
    Legacy(Legacy),
    /// AES-128 as used by RAR 3 and 4.
    Aes128 {
        salt: Option<[u8; 8]>,
    },
    Aes256(Box<Crypt5>),
    /// Named after the version of RAR.
    Unsupported(&'static str),
}

/// The packed data of a file within one volume.
#[derive(Debug, Clone)]
pub(crate) struct Part {
    pub volume: usize,
    pub range: Range<u64>,
    /// Checksums of the packed data itself.
    pub check: Check,
}

/// Something with data: a file, a link or a comment.
#[derive(Debug, Clone, Default)]
pub(crate) struct Member {
    pub parts: Vec<Part>,
    /// Unknown if RAR read the data from a pipe.
    pub size: Option<u64>,
    /// `None` for stored data.
    pub codec: Option<Codec>,
    pub dictionary: u64,
    /// Compression continues where the previous compressed file ended.
    pub solid: bool,
    pub encryption: Encryption,
    pub check: Check,
    /// The beginning of the data is missing, so nothing of it is of use.
    pub headless: Option<Error>,
    /// Why the data ends too early.
    pub cut: Option<Error>,
    /// Number of the chain of solid files this one belongs to.
    pub chain: Option<usize>,
}

/// Files that have to be unpacked one after the other.
#[derive(Debug, Clone, Default)]
pub(crate) struct Chain {
    /// The compressed files in it.
    pub members: Vec<usize>,
    /// Bytes of history the decoder has to keep.
    pub window: u64,
}

/// A file name or other text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Text {
    Unicode(String),
    /// In the code page of the computer the archive was made on.
    Legacy(Vec<u8>),
}

impl Default for Text {
    fn default() -> Self {
        Text::Unicode(String::new())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkKind {
    Symbolic,
    Hard,
    Copy,
}

#[derive(Debug, Clone)]
pub(crate) struct Link {
    pub kind: LinkKind,
    /// `None` if the target is the data of the entry.
    pub target: Option<Text>,
}

/// A file or another object as described by its header.
#[derive(Debug, Default)]
pub(crate) struct FileHeader {
    pub name: Text,
    pub link: Option<Link>,
    /// The kind only tells directories and special files from others.
    pub meta: Metadata,
    /// Compression level from 0 to 5.
    pub level: u8,
    /// Everything about the data except where it is.
    pub member: Member,
    pub comment: Option<Member>,
    pub split_before: bool,
    pub split_after: bool,
}

/// Collects what the headers of all volumes say.
#[derive(Debug, Default)]
pub(crate) struct Builder {
    pub lenient: bool,
    /// Directories are separated by backslashes.
    pub backslashes: bool,
    pub solid: bool,
    pub locked: bool,
    pub recovery: bool,
    pub names_encrypted: bool,
    pub damaged: bool,
    pub comment: Option<(Member, CommentEncoding)>,
    /// Number of NTFS streams that belong to files.
    pub streams: u64,
    files: Vec<FileHeader>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommentEncoding {
    Legacy,
    Utf8,
    Utf16,
}

/// What the headers of an archive say when put together.
#[derive(Debug)]
pub(crate) struct Contents {
    pub entries: Vec<Entry>,
    pub members: Vec<Member>,
    pub chains: Vec<Chain>,
    /// Entries whose link target is still in their data.
    pub unknown_targets: Vec<usize>,
    /// Comments of single files.
    pub comments: Vec<(usize, Member)>,
    pub info: ArchiveInfo,
}

impl Builder {
    pub fn new(lenient: bool) -> Self {
        Builder {
            lenient,
            ..Builder::default()
        }
    }

    /// The last file is not complete yet.
    pub fn is_open(&self) -> bool {
        self.files.last().is_some_and(|f| f.split_after)
    }

    pub fn last_file(&mut self) -> Option<&mut FileHeader> {
        self.files.last_mut()
    }

    /// Members whose last part is in this volume, newest first.
    pub fn in_volume(&mut self, volume: usize) -> impl Iterator<Item = &mut Member> {
        self.files
            .iter_mut()
            .rev()
            .map(|file| &mut file.member)
            .take_while(move |member| {
                member
                    .parts
                    .last()
                    .is_some_and(|part| part.volume == volume)
            })
    }

    /// Take note of a problem, or give up unless told to salvage what is there.
    pub fn problem(&mut self, error: Error) -> Result<()> {
        if !self.lenient {
            return Err(error);
        }
        self.damaged = true;
        Ok(())
    }

    /// Add a file, or the next part of the last one.
    pub fn file(&mut self, mut header: FileHeader, mut part: Part, ctx: &Ctx) -> Result<()> {
        if header.split_after {
            part.check = std::mem::take(&mut header.member.check);
        }
        if header.member.cut.is_some() {
            // It would only say what is known already.
            part.check = Check::default();
        }
        let continued = self.is_open();
        if header.split_before
            && let Some(last) = self.files.last_mut()
            && (last.split_after || last.member.cut.is_some())
            && last.name == header.name
        {
            // What follows after a gap is of no use.
            if last.member.cut.is_none() {
                last.member.parts.push(part);
            }
            last.split_after = header.split_after;
            last.member.check = header.member.check;
            // Only the last part knows how much came out of a pipe.
            last.member.size = header.member.size.or(last.member.size);
            return Ok(());
        }
        if continued {
            self.close(Error::corrupt(
                "a file does not continue in the next volume",
            ))?;
        }
        if header.split_before {
            let error = Error::new(
                ErrorCode::MissingVolume,
                "the file begins in a volume that is missing",
            );
            self.problem(error.clone())?;
            header.member.headless = Some(error);
        }
        ctx.limits().check_entries(self.files.len() as u64 + 1)?;
        header.member.parts.push(part);
        self.files.push(header);
        Ok(())
    }

    /// The last file will not be completed.
    pub fn close(&mut self, reason: Error) -> Result<()> {
        if self.is_open() {
            self.problem(reason.clone())?;
            if let Some(last) = self.files.last_mut() {
                last.split_after = false;
                last.member.cut = Some(reason);
            }
        }
        Ok(())
    }

    pub fn finish(self, format: &str, options: &OpenOptions) -> Contents {
        let decoder = self.name_decoder(options);
        let mut contents = Contents {
            entries: Vec::with_capacity(self.files.len()),
            members: Vec::with_capacity(self.files.len()),
            chains: Vec::new(),
            unknown_targets: Vec::new(),
            comments: Vec::new(),
            info: ArchiveInfo {
                format: format.to_owned(),
                solid: self.solid,
                names_encrypted: self.names_encrypted,
                encrypted: self.names_encrypted,
                damaged: self.damaged,
                name_encoding: decoder.map(|d| d.code_page().label()),
                ..ArchiveInfo::default()
            },
        };
        let path = |text: &Text| {
            let text = match (text, decoder) {
                (Text::Unicode(text), _) => text.clone(),
                (Text::Legacy(raw), Some(decoder)) => decoder.decode(raw),
                (Text::Legacy(raw), None) => String::from_utf8_lossy(raw).into_owned(),
            };
            if self.backslashes {
                text.replace('\\', "/")
            } else {
                text
            }
        };
        let mut open_chain = None;
        for (index, mut file) in self.files.into_iter().enumerate() {
            let member = &mut file.member;
            if member.codec.is_some() {
                let chain = match open_chain {
                    Some(chain) if member.solid => chain,
                    _ => {
                        contents.chains.push(Chain::default());
                        contents.chains.len() - 1
                    }
                };
                open_chain = Some(chain);
                member.chain = Some(chain);
                contents.chains[chain].members.push(index);
            }
            let encrypted = !matches!(member.encryption, Encryption::None);
            contents.info.encrypted |= encrypted;
            if let Some(link) = &file.link {
                let target = link.target.as_ref().map(path).unwrap_or_default();
                if link.target.is_none() {
                    contents.unknown_targets.push(index);
                }
                file.meta.kind = match link.kind {
                    LinkKind::Symbolic => EntryKind::Symlink { target },
                    LinkKind::Hard => EntryKind::Hardlink { target },
                    LinkKind::Copy => EntryKind::Copy { target },
                };
            }
            if let Some(comment) = file.comment {
                contents.comments.push((index, comment));
            }
            let mut name = path(&file.name);
            name.truncate(name.trim_end_matches('/').len());
            contents.entries.push(Entry {
                index,
                path: name,
                size: member.size,
                packed_size: Some(member.parts.iter().map(Part::len).sum()),
                // A keyed checksum tells nobody anything.
                crc32: member
                    .check
                    .crc32
                    .filter(|_| file.meta.kind.is_file() && !member.check.keyed),
                method: file
                    .meta
                    .kind
                    .is_file()
                    .then(|| method_name(&file.member, file.level)),
                encrypted,
                raw_path: match file.name {
                    Text::Legacy(raw) if !raw.is_ascii() => Some(raw),
                    _ => None,
                },
                meta: file.meta,
            });
            contents.members.push(file.member);
        }
        for chain in &mut contents.chains {
            let mut members = chain.members.iter().map(|&i| &contents.members[i]);
            let dictionary = members.clone().map(|m| m.dictionary).max().unwrap_or(0);
            let size = members.try_fold(0u64, |sum, m| sum.checked_add(m.size?));
            chain.window = size.unwrap_or(u64::MAX).min(dictionary);
        }
        contents
    }

    fn name_decoder(&self, options: &OpenOptions) -> Option<NameDecoder> {
        let names: Vec<&[u8]> = self
            .files
            .iter()
            .flat_map(|f| {
                [
                    Some(&f.name),
                    f.link.as_ref().and_then(|l| l.target.as_ref()),
                ]
            })
            .filter_map(|text| match text {
                Some(Text::Legacy(raw)) => Some(raw.as_slice()),
                _ => None,
            })
            .filter(|raw| !raw.is_ascii())
            .collect();
        (!names.is_empty())
            .then(|| NameDecoder::new(names, options.encoding, options.locale.as_deref()))
    }
}

impl Part {
    pub fn len(&self) -> u64 {
        self.range.end - self.range.start
    }
}

/// The method as people know it from RAR.
fn method_name(member: &Member, level: u8) -> String {
    let codec = match member.codec {
        None => return "Store".to_owned(),
        Some(Codec::Rar15) => "RAR 1.5",
        Some(Codec::Rar20) => "RAR 2.0",
        Some(Codec::Rar29) => "RAR 2.9",
        Some(Codec::Rar50) => "RAR 5",
        Some(Codec::Rar70) => "RAR 7",
        Some(Codec::Unknown(version)) => return format!("RAR method {version}"),
    };
    let level = match level {
        1 => "Fastest",
        2 => "Fast",
        3 => "Normal",
        4 => "Good",
        _ => "Best",
    };
    format!("{codec} {level}, {}", size_name(member.dictionary))
}

fn size_name(bytes: u64) -> String {
    let units = [(30, "GiB"), (20, "MiB"), (10, "KiB")];
    let (shift, unit) = units
        .into_iter()
        .find(|(shift, _)| bytes >= 1 << shift && bytes.is_multiple_of(1 << shift))
        .unwrap_or((10, "KiB"));
    format!("{} {unit}", bytes >> shift)
}
