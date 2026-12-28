//! The files of an image, whatever the file system.
//!
//! A file system is read once, when the image is opened. It comes out as a list of
//! [`Node`]s, each with the place of its data, and that is all a [`VolumeReader`]
//! needs to unpack them, in any order and on any number of threads.

use std::{
    collections::{HashMap, HashSet},
    fmt, io,
    io::Read,
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_codecs::parts::PartReader;
use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result,
    charset::{CodePage, NameDecoder},
    entry::ArchiveInfo,
    format::OpenOptions,
    mapped::{Extents, Piece},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
};

/// Where the data of a file is.
pub(crate) enum Content {
    /// Of folders, links and empty files.
    Nothing,
    /// In one piece, like nearly all files of a disc.
    Piece {
        at: u64,
        len: u64,
    },
    /// In several pieces.
    Pieces(Extents),
    /// Somewhere that takes a moment to find out, so it is done when the file is read.
    /// `at` is about where the data begins.
    Made {
        at: u64,
        make: Box<dyn Fn() -> Result<SharedSource> + Send + Sync>,
    },
    Unreadable(Error),
}

impl Content {
    pub fn made(at: u64, make: impl Fn() -> Result<SharedSource> + Send + Sync + 'static) -> Self {
        let make = Box::new(make);
        Content::Made { at, make }
    }

    /// Files are read in the order in which they are stored.
    fn position(&self) -> u64 {
        match self {
            Content::Nothing | Content::Unreadable(_) => 0,
            Content::Piece { at, .. } | Content::Made { at, .. } => *at,
            Content::Pieces(extents) => {
                let mut pieces = extents.pieces().iter();
                let first = pieces.find_map(|piece| match piece {
                    Piece::Data { at, .. } => Some(*at),
                    Piece::Zeros { .. } => None,
                });
                first.unwrap_or(0)
            }
        }
    }

    /// The end of the data, as far as it is known without a closer look.
    pub fn end(&self) -> u64 {
        match self {
            Content::Nothing | Content::Unreadable(_) => 0,
            Content::Piece { at, len } => at.saturating_add(*len),
            Content::Made { at, .. } => *at,
            Content::Pieces(extents) => {
                let ends = extents.pieces().iter().map(|piece| match piece {
                    Piece::Data { at, len } => at.saturating_add(*len),
                    Piece::Zeros { .. } => 0,
                });
                ends.max().unwrap_or(0)
            }
        }
    }
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Content at {}", self.position())
    }
}

/// A name or the target of a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Name {
    Text(String),
    /// In a code page that the file system does not tell.
    Raw(Vec<u8>),
}

impl Name {
    fn len(&self) -> usize {
        match self {
            Name::Text(text) => text.len(),
            Name::Raw(raw) => raw.len(),
        }
    }
}

/// A file or folder of a file system.
#[derive(Debug)]
pub(crate) struct Node {
    /// Number of the folder it is in, which comes before it in the list. `None` in the
    /// root folder.
    pub parent: Option<usize>,
    pub name: Name,
    /// The kind of links is set together with `target`.
    pub meta: Metadata,
    pub target: Option<Name>,
    pub size: Option<u64>,
    /// If it is another one than `size`.
    pub packed_size: Option<u64>,
    pub method: Option<&'static str>,
    pub content: Content,
    /// Files with several names have the same number for each of them.
    pub identity: Option<u64>,
}

impl Node {
    pub fn new(parent: Option<usize>, name: Name, kind: EntryKind) -> Self {
        Node {
            parent,
            name,
            meta: Metadata {
                kind,
                ..Metadata::default()
            },
            target: None,
            size: None,
            packed_size: None,
            method: None,
            content: Content::Nothing,
            identity: None,
        }
    }

    /// Bytes of the name and of the target.
    pub fn text_len(&self) -> usize {
        self.name.len() + self.target.as_ref().map_or(0, Name::len)
    }
}

/// The content of a file system.
#[derive(Debug)]
pub(crate) struct Files {
    pub nodes: Vec<Node>,
    pub label: Option<String>,
    /// Which file system it is.
    pub variant: String,
    /// Something is missing, which is allowed only if `lenient` is.
    pub damaged: bool,
}

/// The path of a folder, and its bytes if a part of them had to be decoded.
struct Path {
    text: String,
    raw: Option<Vec<u8>>,
}

type Verify = Box<dyn Fn(&Ctx) -> Result<()> + Send + Sync>;

/// A checksum of the whole image, which is verified once all files have been read. Until
/// then nobody has to wait for it.
pub(crate) struct Check {
    verify: Verify,
    /// The files that have not been read yet.
    left: Mutex<HashSet<usize>>,
}

impl Check {
    pub fn new(verify: impl Fn(&Ctx) -> Result<()> + Send + Sync + 'static) -> Self {
        Check {
            verify: Box::new(verify),
            left: Mutex::default(),
        }
    }
}

impl fmt::Debug for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Check")
    }
}

/// Everything a reader needs to know about an image.
#[derive(Debug, Default)]
pub(crate) struct Volume {
    pub info: ArchiveInfo,
    /// The image is unpacked in large blocks while it is being read.
    pub is_packed: bool,
    pub check: Option<Check>,
    pub entries: Vec<Entry>,
    contents: Vec<Content>,
}

impl Volume {
    /// Give the files their paths. Names in an unknown code page are decoded together,
    /// because a single one says little.
    pub fn new(
        info: ArchiveInfo,
        nodes: Vec<Node>,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Self> {
        let mut volume = Volume {
            info,
            is_packed: false,
            check: None,
            entries: Vec::with_capacity(nodes.len()),
            contents: Vec::with_capacity(nodes.len()),
        };
        let raw = |name: &Name| matches!(name, Name::Raw(raw) if !raw.is_ascii());
        let texts = nodes
            .iter()
            .flat_map(|node| [Some(&node.name), node.target.as_ref()]);
        let unknown = texts.flatten().filter_map(|name| match name {
            Name::Raw(bytes) if raw(name) => Some(&bytes[..]),
            _ => None,
        });
        let unknown: Vec<&[u8]> = unknown.collect();
        let has_unknown = !unknown.is_empty();
        let decoder = NameDecoder::new(unknown, options.encoding, options.locale.as_deref());
        // The bytes are of use only if somebody might want to decode them differently.
        let keeps_bytes = has_unknown && decoder.code_page() != CodePage::UTF_8;
        if keeps_bytes {
            volume.info.name_encoding = Some(decoder.code_page().label());
        }
        let decode = |name: &Name| match name {
            Name::Text(text) => text.clone(),
            Name::Raw(raw) => decoder.decode(raw),
        };

        let mut folders: HashMap<usize, Path> = HashMap::new();
        let mut known: HashMap<u64, usize> = HashMap::new();
        let mut path_bytes = 0;
        for (index, node) in nodes.into_iter().enumerate() {
            let folder = node.parent.and_then(|parent| folders.get(&parent));
            let mut path = Path {
                text: decode(&node.name),
                raw: (keeps_bytes && raw(&node.name)).then(Vec::new),
            };
            if let Some(folder) = folder {
                path.text = format!("{}/{}", folder.text, path.text);
            }
            if path.raw.is_some() || folder.is_some_and(|folder| folder.raw.is_some()) {
                let mut bytes = match folder {
                    Some(Path { raw: Some(raw), .. }) => [raw, &b"/"[..]].concat(),
                    Some(Path { text, .. }) => [text.as_bytes(), b"/"].concat(),
                    None => Vec::new(),
                };
                bytes.extend_from_slice(match &node.name {
                    Name::Text(text) => text.as_bytes(),
                    Name::Raw(raw) => raw,
                });
                path.raw = Some(bytes);
            }

            // In deep folders with long names the paths can take up much more room than
            // the names in the image.
            path_bytes += (path.text.len() + path.raw.as_ref().map_or(0, Vec::len)) as u64;
            ctx.limits().check_decoder_memory(path_bytes)?;

            let mut entry = Entry {
                index,
                path: path.text.clone(),
                meta: node.meta,
                size: node.size,
                packed_size: node.packed_size.or(node.size),
                method: node.method.map(str::to_owned),
                raw_path: path.raw.clone(),
                ..Entry::default()
            };
            let mut content = node.content;
            if let Some(target) = &node.target {
                let target = decode(target);
                entry.meta.kind = EntryKind::Symlink { target };
            }
            if entry.is_dir() {
                folders.insert(index, path);
            }
            if let Some(identity) = node.identity {
                let first = *known.entry(identity).or_insert(index);
                if let Some(first) = volume.entries.get(first) {
                    let target = first.path.clone();
                    entry.meta.kind = EntryKind::Hardlink { target };
                    content = Content::Nothing;
                }
            }
            volume.entries.push(entry);
            volume.contents.push(content);
        }
        Ok(volume)
    }

    /// `image` is what the places in the [`Content`] refer to.
    pub fn into_reader(self, image: SharedSource) -> Box<dyn ArchiveReader> {
        let check = self.check.map(|mut check| {
            let files = self.entries.iter().filter(|entry| entry.is_file());
            check.left = Mutex::new(files.map(|entry| entry.index).collect());
            Arc::new(check)
        });
        Box::new(VolumeReader {
            image,
            info: self.info,
            is_packed: self.is_packed,
            check,
            entries: self.entries.into(),
            contents: self.contents.into(),
        })
    }
}

/// Unpacks the files of a [`Volume`].
#[derive(Clone)]
struct VolumeReader {
    image: SharedSource,
    info: ArchiveInfo,
    is_packed: bool,
    check: Option<Arc<Check>>,
    entries: Arc<[Entry]>,
    contents: Arc<[Content]>,
}

/// Files that begin in the same stretch of this length are read by the same thread if the
/// image is packed: they are likely to be parts of the same block.
const NEIGHBOURHOOD: u64 = 4 << 20;
/// How much of a large file one thread unpacks at a time.
const PART_LEN: u64 = 4 << 20;

impl VolumeReader {
    fn data(&self, entry: &Entry, ctx: &Ctx) -> Result<Box<dyn Read + '_>> {
        let source: SharedSource = match &self.contents[entry.index] {
            Content::Nothing => return Ok(Box::new(io::empty())),
            &Content::Piece { at, len } => {
                let piece = Piece::Data { at, len };
                Arc::new(Extents::new(Arc::clone(&self.image), [piece])?)
            }
            Content::Pieces(extents) => Arc::new(extents.clone()),
            Content::Made { make, .. } => make()?,
            Content::Unreadable(error) => return Err(error.clone()),
        };
        let size = source.size();
        let data: Box<dyn Read> = if self.is_packed && ctx.threads() > 1 && size > 4 * PART_LEN {
            let parts = (0..size.div_ceil(PART_LEN)).map(|part| part * PART_LEN);
            let read = move |at| source.read_vec_at(at, (size - at).min(PART_LEN) as usize);
            Box::new(PartReader::new(parts, ctx.threads(), read))
        } else {
            Box::new(source.cursor())
        };
        let data = VerifyingReader::new(data, entry.size, entry.crc32);
        Ok(Box::new(data))
    }

    /// Verify the checksum of the image if these were the last files.
    fn finish(&self, read: &[usize], ctx: &Ctx) -> Result<()> {
        let Some(check) = &self.check else {
            return Ok(());
        };
        let is_complete = {
            let mut left = check.left.lock().unwrap_or_else(PoisonError::into_inner);
            let was_empty = left.is_empty();
            for index in read {
                left.remove(index);
            }
            left.is_empty() && !was_empty
        };
        match is_complete {
            true => (check.verify)(ctx),
            false => Ok(()),
        }
    }
}

impl ArchiveReader for VolumeReader {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let mut selected: Vec<&Entry> = match selection {
            Selection::All => self.entries.iter().collect(),
            Selection::Indices(indices) => indices
                .iter()
                .filter_map(|&i| self.entries.get(i))
                .collect(),
        };
        selected.sort_by_key(|entry| self.contents[entry.index].position());
        let mut read = Vec::new();
        for entry in selected {
            ctx.check_cancelled()?;
            if deliver(sink, entry, self.data(entry, ctx))? == Flow::Stop {
                break;
            }
            read.push(entry.index);
        }
        self.finish(&read, ctx)
    }

    fn block(&self, index: usize) -> usize {
        match self.contents.get(index) {
            Some(content) if self.is_packed => {
                usize::try_from(content.position() / NEIGHBOURHOOD).unwrap_or(0)
            }
            _ => index,
        }
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(self.clone()))
    }
}
