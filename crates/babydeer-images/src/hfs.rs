//! HFS+ (Mac OS Extended) and its predecessor HFS, the file systems of the Mac until 2017.
//!
//! Based on Apple's Technical Note 1150 for HFS+ and on "Inside Macintosh: Files" for HFS.
//!
//! # Layout
//!
//! All numbers are big-endian. The description of the volume is 1024 bytes behind its
//! beginning, with a copy 1024 bytes before its end:
//!
//! ```text
//! HFS+   0 "H+" or "HX"   2 u16 version (4 or 5)   40 u32 length of a block
//!      192, 272, 352 fork of the table of extents, of the catalog, of the attributes
//! fork   0 u64 length   12 u32 number of blocks   16 the first 8 extents, each u32 block, u32 count
//!
//! HFS    0 "BD"   18 u16 number of blocks   20 u32 length of a block
//!       28 u16 where block 0 begins, in sectors of 512 bytes   36 name, with a length byte
//!      130 u32 length and 134 three extents (u16 block, u16 count) of the table of extents
//!      146 the same for the catalog
//!      124 "H+" if this is only a wrapper around an HFS+ volume, whose extent is at 126
//! ```
//!
//! The three tables are B-trees, see [`tree`]:
//!
//! * The *catalog* has a record for each file and folder. Its key is the number of the
//!   folder it is in (2 for the root folder) and its name.
//! * The *table of extents* has the pieces of files that are in more than 8 (HFS: 3).
//!   The key is the kind of the fork, the number of the file and the block in the file.
//! * The *attributes* have the number of the file and a name as their key. Only one is of
//!   interest here, that of [compressed files](crate::decmpfs).
//!
//! ```text
//! HFS+  0 u16 kind: 1 folder, 2 file, others lead back to the folder and are left out
//!       2 u16 flags (20: one of several links)   41 u8 flags of BSD (20: compressed)
//!       8 u32 number   12, 16, 24 u32 time created, modified, accessed
//!      32 u32 user   36 u32 group   42 u16 mode as on Unix, 0 if not set   44 u32 link
//!      48 type of the file   52 program that made it   88 data fork   168 resource fork
//! HFS   0 u8 kind   folder: 6 u32 number   10, 14 u32 time created, modified
//!       file: 20 u32 number   26, 36 u32 length of the forks   44, 48 u32 times
//!       74, 86 three extents of each fork
//! ```
//!
//! Times are in seconds since 1904, in UTC with HFS+ and in local time with HFS. Several
//! names for one file (hard links) are small files of the type `hlnk` that refer to a file
//! `iNode` and the number `link`, in a folder nobody gets to see.

mod tree;

use std::{collections::HashMap, sync::Arc};

use babydeer_core::{
    Ctx, EntryKind, Error, Metadata, Result,
    mapped::{Extents, Piece},
    source::{SharedSource, SourceExt},
    time::{Timestamp, from_unix},
};
use jiff::SignedDuration;

use self::tree::Tree;
use crate::{
    decmpfs,
    fields::{Civil, Fields},
    folders::{self, Link, Object},
    volume::{Content, Files, Name},
};

const ROOT: u64 = 2;
const SECOND_1970: i64 = 2_082_844_800;

const EXTENTS_FILE: u32 = 3;
const CATALOG_FILE: u32 = 4;
const ATTRIBUTES_FILE: u32 = 8;

const DATA: u8 = 0;
const RESOURCES: u8 = 0xff;

const MAX_TARGET_LEN: u64 = 16 << 10;

/// The volume header has "H+" or a similar mark, and what follows makes sense.
pub(crate) fn is_header(header: &[u8]) -> bool {
    match header.part(0, 2) {
        b"H+" | b"HX" => {
            let block_len = header.u32_be(40);
            matches!(header.u16_be(2), 4 | 5) && block_len >= 512 && block_len.is_power_of_two()
        }
        b"BD" => {
            let block_len = header.u32_be(20);
            block_len > 0 && block_len.is_multiple_of(512) && header.byte(36) <= 27
        }
        _ => false,
    }
}

/// Pieces of a file, with the number of its block that each of them begins with.
type MoreExtents = Vec<(u32, Vec<Extent>)>;

/// Where a volume is, and which of the two it is.
#[derive(Clone)]
struct Volume {
    image: SharedSource,
    is_plus: bool,
    /// Position of block 0.
    blocks_at: u64,
    block_len: u64,
    /// Extents that did not fit into the records of the files, by kind and number.
    more: Arc<HashMap<(u8, u32), MoreExtents>>,
}

#[derive(Clone, Copy, Debug)]
struct Extent {
    block: u32,
    count: u32,
}

/// One of the two parts of a file.
#[derive(Clone, Debug)]
struct Fork {
    size: u64,
    extents: Vec<Extent>,
}

impl Fork {
    fn plus(record: &[u8]) -> Self {
        Fork {
            size: record.u64_be(0),
            extents: extents_plus(record.part(16, 64)),
        }
    }

    fn standard(size: u32, extents: &[u8]) -> Self {
        Fork {
            size: size.into(),
            extents: extents_standard(extents),
        }
    }
}

fn extents_plus(record: &[u8]) -> Vec<Extent> {
    let extents = record.as_chunks::<8>().0.iter().map(|extent| Extent {
        block: extent.u32_be(0),
        count: extent.u32_be(4),
    });
    extents.filter(|extent| extent.count > 0).collect()
}

fn extents_standard(record: &[u8]) -> Vec<Extent> {
    let extents = record.as_chunks::<4>().0.iter().map(|extent| Extent {
        block: extent.u16_be(0).into(),
        count: extent.u16_be(2).into(),
    });
    extents.filter(|extent| extent.count > 0).collect()
}

impl Volume {
    fn position(&self, extent: &Extent) -> u64 {
        self.blocks_at + u64::from(extent.block) * self.block_len
    }

    /// The pieces of a fork, cut to its size.
    fn pieces(&self, fork: &Fork, kind: u8, number: u32) -> Result<Vec<Piece>> {
        let mut blocks = 0u64;
        let mut left = fork.size;
        let mut pieces = Vec::new();
        let mut add = |extents: &[Extent]| {
            for extent in extents {
                let len = u64::from(extent.count) * self.block_len;
                let len = len.min(left);
                left -= len;
                blocks += u64::from(extent.count);
                if len > 0 {
                    let at = self.position(extent);
                    pieces.push(Piece::Data { at, len });
                }
            }
            (blocks, left)
        };
        let (mut blocks, mut left) = add(&fork.extents);
        // Every step finds at least one more block.
        let more = self.more.get(&(kind, number));
        while left > 0
            && let Some(more) = more
            && let Ok(at) = more.binary_search_by_key(&blocks, |(first, _)| (*first).into())
            && !more[at].1.is_empty()
        {
            (blocks, left) = add(&more[at].1);
        }
        if left > 0 {
            return Err(Error::corrupt("it is not known where all of the file is"));
        }
        Ok(pieces)
    }

    fn open(&self, fork: &Fork, kind: u8, number: u32) -> Result<SharedSource> {
        let pieces = self.pieces(fork, kind, number)?;
        Ok(Arc::new(Extents::new(Arc::clone(&self.image), pieces)?))
    }

    fn tree(&self, fork: &Fork, number: u32) -> Result<Tree> {
        if fork.size > self.image.size() {
            return Err(Error::corrupt(
                "a table of the file system is impossibly large",
            ));
        }
        Tree::open(self.open(fork, DATA, number)?, self.is_plus)
    }

    fn content(&self, fork: &Fork, number: u32) -> Content {
        match self.pieces(fork, DATA, number) {
            Err(error) => Content::Unreadable(error),
            Ok(pieces) => match *pieces {
                [] => Content::Nothing,
                [Piece::Data { at, len }] => Content::Piece { at, len },
                _ => match Extents::new(Arc::clone(&self.image), pieces) {
                    Ok(extents) => Content::Pieces(extents),
                    Err(error) => Content::Unreadable(error),
                },
            },
        }
    }
}

/// A file or folder as the catalog describes it.
struct Record {
    parent: u32,
    name: Name,
    number: u32,
    is_folder: bool,
    meta: Metadata,
    /// The format bits of the mode.
    format: u16,
    /// A link to a folder, not only an alias of the Finder, which has the same type.
    has_link_chain: bool,
    is_compressed: bool,
    link: u32,
    /// Type and program.
    kind: [u8; 8],
    data: Fork,
    resources: Fork,
}

/// The files of a volume with HFS+ or HFS, `None` if it is something else.
pub(crate) fn read(image: &SharedSource, lenient: bool, ctx: &Ctx) -> Result<Option<Files>> {
    const HEADER_AT: u64 = 1024;
    let mut start = 0;
    let mut header = image.read_up_to_at(HEADER_AT, 512)?;
    if header.starts_with(b"BD") && header.part(124, 2) == b"H+" && is_header(&header) {
        start = u64::from(header.u16_be(28)) * 512
            + u64::from(header.u16_be(126)) * u64::from(header.u32_be(20));
        header = image.read_up_to_at(start + HEADER_AT, 512)?;
    }
    let mut damaged = false;
    if !is_header(&header) {
        // Only looked for if nothing else is known about the image.
        let copy_at = image.size().saturating_sub(HEADER_AT);
        let copy = image.read_up_to_at(copy_at, 512)?;
        if !lenient || !is_header(&copy) || copy.starts_with(b"BD") {
            return Ok(None);
        }
        header = copy;
        damaged = true;
    }
    let is_plus = !header.starts_with(b"BD");
    let mut volume = Volume {
        image: Arc::clone(image),
        is_plus,
        blocks_at: start,
        block_len: header.u32_be(if is_plus { 40 } else { 20 }).into(),
        more: Arc::default(),
    };
    let (extents, catalog, attributes) = if is_plus {
        let fork = |at| Fork::plus(header.part(at, 80));
        (fork(192), fork(272), Some(fork(352)))
    } else {
        volume.blocks_at += u64::from(header.u16_be(28)) * 512;
        let fork = |at| Fork::standard(header.u32_be(at), header.part(at + 4, 12));
        (fork(130), fork(146), None)
    };

    let mut reader = Reader {
        volume,
        ctx,
        lenient,
        damaged,
        bytes: 0,
    };
    reader.read_extents(&extents)?;
    let compressed = match attributes {
        Some(fork) => reader.read_attributes(&fork)?,
        None => HashMap::new(),
    };
    let records = reader.read_catalog(&catalog)?;
    let label = reader.label(&records, &header);
    let (links, objects) = reader.link(records, compressed)?;
    let (nodes, is_incomplete) = folders::list(links, objects, ROOT, lenient, ctx)?;
    Ok(Some(Files {
        nodes,
        label,
        variant: match header.part(0, 2) {
            b"H+" => "HFS+",
            b"HX" => "HFSX",
            _ => "HFS",
        }
        .to_owned(),
        damaged: reader.damaged || is_incomplete,
    }))
}

struct Reader<'a> {
    volume: Volume,
    ctx: &'a Ctx,
    lenient: bool,
    damaged: bool,
    /// Memory taken up by what was read so far.
    bytes: u64,
}

impl Reader<'_> {
    fn damage(&mut self, error: Error) -> Result<()> {
        if !self.lenient || error.is_fatal() {
            return Err(error);
        }
        self.damaged = true;
        Ok(())
    }

    /// Keep an eye on the memory: several files can refer to the same data.
    fn count(&mut self, bytes: usize) -> Result<()> {
        self.bytes += bytes as u64;
        self.ctx.limits().check_decoder_memory(self.bytes)
    }

    /// Call `visit` with the key and the data of all records.
    fn walk(
        &mut self,
        fork: &Fork,
        number: u32,
        mut visit: impl FnMut(&[u8], &[u8]) -> Result<()>,
    ) -> Result<()> {
        let tree = match self.volume.tree(fork, number) {
            Ok(tree) => tree,
            Err(error) => return self.damage(error),
        };
        let limits = self.ctx.limits();
        let mut bytes = self.bytes;
        let mut count = 0;
        let result = tree.walk(self.ctx, &mut |record| {
            bytes += (record.key.len() + record.data.len()) as u64;
            count += 1;
            if count % 256 == 0 {
                limits.check_decoder_memory(bytes)?;
            }
            visit(record.key, record.data)
        });
        self.bytes = bytes;
        let Err(error) = result else { return Ok(()) };
        self.damage(error)?;
        tree.salvage(self.ctx, &mut |record| visit(record.key, record.data))
    }

    fn read_extents(&mut self, fork: &Fork) -> Result<()> {
        let is_plus = self.volume.is_plus;
        let mut more: HashMap<_, Vec<_>> = HashMap::new();
        self.walk(fork, EXTENTS_FILE, |key, data| {
            let (number, first, extents) = match is_plus {
                true => (key.u32_be(2), key.u32_be(6), extents_plus(data.part(0, 64))),
                false => (
                    key.u32_be(1),
                    key.u16_be(5).into(),
                    extents_standard(data.part(0, 12)),
                ),
            };
            let pieces = more.entry((key.byte(0), number)).or_default();
            pieces.push((first, extents));
            Ok(())
        })?;
        for pieces in more.values_mut() {
            pieces.sort_by_key(|(first, _)| *first);
            pieces.dedup_by_key(|(first, _)| *first);
        }
        self.volume.more = Arc::new(more);
        Ok(())
    }

    /// The descriptions of compressed files.
    fn read_attributes(&mut self, fork: &Fork) -> Result<HashMap<u32, Vec<u8>>> {
        const INLINE: u32 = 0x10;
        let wanted: Vec<u8> = decmpfs::ATTRIBUTE
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let mut found = HashMap::new();
        self.walk(fork, ATTRIBUTES_FILE, |key, data| {
            if key.part(12, usize::MAX) != wanted {
                return Ok(());
            }
            let len = data.u32_be(12) as usize;
            // It never gets so long that it would have to be stored elsewhere. An empty
            // one makes the file unreadable.
            let is_valid = data.u32_be(0) == INLINE && data.len() >= 16 + len;
            let value = if is_valid { data.part(16, len) } else { &[] };
            found.insert(key.u32_be(2), value.to_vec());
            Ok(())
        })?;
        Ok(found)
    }

    fn read_catalog(&mut self, fork: &Fork) -> Result<Vec<Record>> {
        let is_plus = self.volume.is_plus;
        let limits = *self.ctx.limits();
        let mut records: Vec<Record> = Vec::new();
        self.walk(fork, CATALOG_FILE, |key, data| {
            let record = match is_plus {
                true => record_plus(key, data),
                false => record_standard(key, data),
            };
            records.extend(record);
            limits.check_entries(records.len() as u64)
        })?;
        if !self.lenient && !records.iter().any(|record| record.is_root()) {
            return Err(Error::corrupt("the root folder of the volume is missing"));
        }
        if self.damaged {
            // Remains of old versions of the tables may have been read as well.
            let mut known = std::collections::HashSet::new();
            records.retain(|record| {
                let name = match &record.name {
                    Name::Text(text) => text.clone().into_bytes(),
                    Name::Raw(raw) => raw.clone(),
                };
                known.insert((record.parent, name))
            });
        }
        Ok(records)
    }

    fn label(&self, records: &[Record], header: &[u8]) -> Option<String> {
        let label = match self.volume.is_plus {
            true => match &records.iter().find(|record| record.is_root())?.name {
                Name::Text(text) => text.clone(),
                Name::Raw(_) => return None,
            },
            false => {
                let len = usize::from(header.byte(36));
                String::from_utf8(header.part(37, len).to_vec()).ok()?
            }
        };
        Some(label).filter(|label| !label.is_empty())
    }

    /// Find out which names belong to which files.
    fn link(
        &mut self,
        records: Vec<Record>,
        mut compressed: HashMap<u32, Vec<u8>>,
    ) -> Result<(Vec<Link>, Vec<Object>)> {
        const FILES: &str = "\0\0\0\0HFS+ Private Data";
        const FOLDERS: &str = ".HFS+ Private Directory Data\r";
        let is_plus = self.volume.is_plus;
        let private = |record: &Record| {
            is_plus
                && u64::from(record.parent) == ROOT
                && matches!(&record.name, Name::Text(name) if name == FILES || name == FOLDERS)
        };
        let hidden: Vec<u32> = records
            .iter()
            .filter(|record| private(record))
            .map(|record| record.number)
            .collect();
        let mut links = Vec::with_capacity(records.len());
        let mut objects = Vec::with_capacity(records.len());
        // Files with several names, and the names, which may come first.
        let mut shared: HashMap<String, usize> = HashMap::new();
        let mut waiting: Vec<(Link, String)> = Vec::new();
        for record in records {
            let is_journal = is_plus
                && u64::from(record.parent) == ROOT
                && matches!(&record.name, Name::Text(name)
                    if name == ".journal" || name == ".journal_info_block");
            if record.is_root() || private(&record) || is_journal {
                continue;
            }
            let parent = u64::from(record.parent);
            let wanted = match &record.kind {
                b"hlnkhfs+" => Some(format!("iNode{}", record.link)),
                b"fdrpMACS" if record.has_link_chain => Some(format!("dir_{}", record.link)),
                _ => None,
            };
            if let Some(wanted) = wanted.filter(|_| is_plus) {
                let object = usize::MAX;
                let name = record.name;
                waiting.push((
                    Link {
                        parent,
                        name,
                        object,
                    },
                    wanted,
                ));
                continue;
            }
            let object = objects.len();
            if hidden.contains(&record.parent) {
                if let Name::Text(name) = &record.name {
                    shared.insert(name.clone(), object);
                }
            } else {
                let name = record.name.clone();
                links.push(Link {
                    parent,
                    name,
                    object,
                });
            }
            let attribute = compressed.remove(&record.number);
            objects.push(self.object(record, attribute)?);
        }
        for (mut link, wanted) in waiting {
            link.object = match shared.get(&wanted) {
                Some(&object) => object,
                None => {
                    let mut object = Object::new(Metadata::default());
                    let error = Error::corrupt("the file that this hard link refers to is missing");
                    object.content = Content::Unreadable(error);
                    objects.push(object);
                    objects.len() - 1
                }
            };
            links.push(link);
        }
        // Hard links should not stand behind everything else.
        links.sort_by(|a, b| match (&a.name, &b.name) {
            (Name::Text(a_name), Name::Text(b_name)) if is_plus => {
                (a.parent, a_name).cmp(&(b.parent, b_name))
            }
            _ => a.parent.cmp(&b.parent),
        });
        Ok((links, objects))
    }

    fn object(&mut self, record: Record, attribute: Option<Vec<u8>>) -> Result<Object> {
        const SYMLINK: u16 = 0xa000;
        const REGULAR: u16 = 0x8000;
        let (number, volume) = (record.number, &self.volume);
        let mut object = Object::new(record.meta);
        if record.is_folder {
            object.folder = Some(number.into());
            return Ok(object);
        }
        if record.format == SYMLINK {
            let target = match record.data.size {
                0..=MAX_TARGET_LEN => volume
                    .open(&record.data, DATA, number)
                    .and_then(|data| data.read_vec_at(0, record.data.size as usize)),
                _ => Err(Error::corrupt("the target of a link is impossibly long")),
            };
            match target {
                Ok(target) => {
                    self.count(target.len())?;
                    let target = String::from_utf8_lossy(&target).into_owned();
                    object.target = Some(Name::Text(target));
                }
                Err(error) => object.content = Content::Unreadable(error),
            }
            return Ok(object);
        }
        if !matches!(record.format, 0 | REGULAR) {
            object.meta.kind = EntryKind::Special;
            return Ok(object);
        }
        let Some(attribute) = attribute else {
            object.size = Some(record.data.size);
            object.method = Some("Store");
            object.content = match record.data.size {
                0 if record.is_compressed => Content::Unreadable(decmpfs::missing()),
                _ => volume.content(&record.data, number),
            };
            if let Content::Pieces(extents) = &object.content {
                self.count(size_of_val(extents.pieces()))?;
            }
            return Ok(object);
        };
        let header = match decmpfs::Header::read(&attribute) {
            Ok(header) => header,
            Err(error) => {
                object.content = Content::Unreadable(error);
                return Ok(object);
            }
        };
        object.size = Some(header.size);
        object.method = header.method_name();
        if header.is_in_resource_fork() {
            object.packed_size = Some(record.resources.size);
            let first = record.resources.extents.first();
            let at = first.map_or(0, |extent| volume.position(extent));
            let (volume, resources) = (volume.clone(), record.resources);
            object.content = Content::made(at, move || {
                header.open(volume.open(&resources, RESOURCES, number)?)
            });
        } else {
            let packed = attribute.part(decmpfs::HEADER_LEN, usize::MAX).to_vec();
            object.packed_size = Some(packed.len() as u64);
            object.content = Content::made(0, move || header.open(Arc::new(packed.clone())));
        }
        Ok(object)
    }
}

impl Record {
    fn is_root(&self) -> bool {
        self.is_folder && u64::from(self.number) == ROOT
    }
}

fn record_plus(key: &[u8], data: &[u8]) -> Option<Record> {
    const FOLDER: u16 = 1;
    const FILE: u16 = 2;
    const HAS_LINK_CHAIN: u16 = 0x20;
    const IS_COMPRESSED: u8 = 0x20;
    let kind = data.u16_be(0);
    if !matches!(kind, FOLDER | FILE) {
        return None;
    }
    let units = key.part(6, 2 * usize::from(key.u16_be(4)));
    let units = units.as_chunks::<2>().0.iter();
    let units: Vec<u16> = units.map(|unit| u16::from_be_bytes(*unit)).collect();
    let mode = data.u16_be(42);
    let time = |at| match data.u32_be(at) {
        0 => None,
        seconds => from_unix(i64::from(seconds) - SECOND_1970),
    };
    let is_folder = kind == FOLDER;
    Some(Record {
        parent: key.u32_be(0),
        // In programs for people the two characters are swapped.
        name: Name::Text(String::from_utf16_lossy(&units).replace('/', ":")),
        number: data.u32_be(8),
        is_folder,
        meta: Metadata {
            kind: entry_kind(is_folder),
            modified: time(16),
            created: time(12),
            accessed: time(24),
            unix_mode: (mode != 0).then_some(u32::from(mode & 0o7777)),
            uid: (mode != 0).then_some(data.u32_be(32)),
            gid: (mode != 0).then_some(data.u32_be(36)),
            ..Metadata::default()
        },
        format: mode & 0xf000,
        has_link_chain: data.u16_be(2) & HAS_LINK_CHAIN != 0,
        is_compressed: data.byte(41) & IS_COMPRESSED != 0,
        link: data.u32_be(44),
        kind: data.array(48),
        data: Fork::plus(data.part(88, 80)),
        resources: Fork::plus(data.part(168, 80)),
    })
}

fn record_standard(key: &[u8], data: &[u8]) -> Option<Record> {
    const FOLDER: u8 = 1;
    const FILE: u8 = 2;
    let kind = data.byte(0);
    if !matches!(kind, FOLDER | FILE) {
        return None;
    }
    let is_folder = kind == FOLDER;
    let (number, created, modified) = match is_folder {
        true => (data.u32_be(6), data.u32_be(10), data.u32_be(14)),
        false => (data.u32_be(20), data.u32_be(44), data.u32_be(48)),
    };
    let name = key.part(6, key.byte(5).into());
    let name: Vec<u8> = name
        .iter()
        .map(|&byte| if byte == b'/' { b':' } else { byte })
        .collect();
    Some(Record {
        parent: key.u32_be(1),
        name: Name::Raw(name),
        number,
        is_folder,
        meta: Metadata {
            kind: entry_kind(is_folder),
            modified: local_time(modified),
            created: local_time(created),
            ..Metadata::default()
        },
        format: 0,
        has_link_chain: false,
        is_compressed: false,
        link: 0,
        kind: data.array(4),
        data: Fork::standard(data.u32_be(26), data.part(74, 12)),
        resources: Fork::standard(data.u32_be(36), data.part(86, 12)),
    })
}

fn entry_kind(is_folder: bool) -> EntryKind {
    match is_folder {
        true => EntryKind::Directory,
        false => EntryKind::File,
    }
}

fn local_time(seconds: u32) -> Option<Timestamp> {
    if seconds == 0 {
        return None;
    }
    let start = jiff::civil::date(1904, 1, 1).at(0, 0, 0, 0);
    let time = start
        .checked_add(SignedDuration::from_secs(seconds.into()))
        .ok()?;
    let part = |n: i8| n.unsigned_abs();
    Civil {
        year: time.year().into(),
        month: part(time.month()),
        day: part(time.day()),
        hour: part(time.hour()),
        minute: part(time.minute()),
        second: part(time.second()),
        nanosecond: 0,
        minutes_east: None,
    }
    .timestamp()
}
