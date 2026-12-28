//! APFS, the file system of the Mac, the iPhone and their relatives since 2017.
//!
//! Based on Apple's
//! [Apple File System Reference](https://developer.apple.com/support/downloads/Apple-File-System-Reference.pdf).
//!
//! # Layout
//!
//! All numbers are little-endian. A *container* holds several *volumes*, which share its
//! space. Nothing is ever overwritten: what changes gets a new place, and in the end a new
//! superblock is written into a ring of blocks. The one with the highest number of a
//! transaction describes the present state.
//!
//! ```text
//! container  32 "NXSB"   36 u32 length of a block   64 u64 features a reader has to know
//!           104 u32 length and 112 u64 beginning of the ring   160 u64 object map
//!           180 u32 most volumes there can be   184 u64 number of each volume, or 0
//! volume     32 "APSB"   56 u64 features a reader has to know   116 u32 kind of the root tree
//!           128 u64 object map   136 u64 root tree   264 u64 flags   704 name[256]
//!          1032 u64 tree of the extents and 1040 u32 its kind, on sealed volumes
//! ```
//!
//! Everything about the files of a volume is in one [tree], ordered by the number of the
//! file. The key begins with a u64 with the kind of the record in its upper four bits:
//!
//! ```text
//! 3 file       0 u64 folder   8 u64 number of its data   16 u64 created, 24 modified,
//!              40 accessed, in nanoseconds since 1970   68 u32 flags   72 u32 user
//!              76 u32 group   80 u16 mode   92 more fields: u16 count, u16 length,
//!              then u8 kind, u8 flags, u16 length for each, then their values, filled up
//!              to 8 bytes. Kind 8 begins with the u64 size of the file.
//! 4 attribute  key: u16 length, name   value: u16 flags, u16 length, the data, or the
//!              u64 number and u64 size of the data if the first flag is set
//! 8 extent     key: u64 position in the file   value: u64 length and u64 block, 0 for a hole
//! 9 name       key: u32 whose lower 10 bits are the length, or only u16 length; the name
//!              value: u64 number of the file
//! ```
//!
//! The root folder has the number 2. Files that are copies of each other (clones) refer to
//! the same blocks. The target of a link is an attribute, and so are the two parts of
//! [compressed files](crate::decmpfs).

mod tree;

use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::Arc,
};

use babydeer_core::{
    Ctx, EntryKind, Error, Metadata, Result,
    mapped::{Extents, Piece},
    source::{SharedSource, SourceExt},
    time::{Timestamp, from_unix_nanos},
};

use self::tree::{Blocks, ObjectMap, SUPERBLOCK, Tree, VOLUME, is_physical};
use crate::{
    decmpfs,
    fields::Fields,
    folders::{self, Link, Object},
    volume::{Content, Files, Name},
};

const ROOT: u64 = 2;
const MAX_VOLUMES: u32 = 100;

const SYMLINK_ATTRIBUTE: &[u8] = b"com.apple.fs.symlink";
const RESOURCE_FORK: &[u8] = b"com.apple.ResourceFork";

/// Whether an image begins with a container.
pub(crate) fn is_container(head: &[u8]) -> bool {
    let block_len = head.u32_le(36);
    head.part(32, 4) == b"NXSB"
        && (4096..=65536).contains(&block_len)
        && block_len.is_power_of_two()
}

/// Its name, and what is in it.
pub(crate) type NamedVolume = (String, Result<Files>);

/// The volumes of a container, `None` if the image is something else. Those that cannot be
/// read come with the reason, and their name if it is known.
pub(crate) fn read(
    image: &SharedSource,
    lenient: bool,
    ctx: &Ctx,
) -> Result<Option<Vec<NamedVolume>>> {
    const MANY_DISKS: u64 = 0x100;
    let head = image.read_up_to_at(0, 4096)?;
    if !is_container(&head) {
        return Ok(None);
    }
    let blocks = Blocks {
        image: Arc::clone(image),
        len: head.u32_le(36) as usize,
    };
    let container = newest_superblock(&blocks, &head, ctx)?;
    if container.u64_le(64) & MANY_DISKS != 0 {
        let error = "the APFS container is spread over two disks (Fusion Drive)";
        return Err(Error::unsupported_format(error));
    }
    let transaction = container.u64_le(16);
    let map = ObjectMap::read(&blocks, container.u64_le(160), transaction, ctx)?;
    let count = container.u32_le(180).min(MAX_VOLUMES) as usize;
    let mut volumes = Vec::new();
    let mut known = HashSet::new();
    let mut names = 0;
    for index in 0..count {
        let object = container.u64_le(184 + 8 * index);
        if object == 0 || !known.insert(object) {
            continue;
        }
        let volume = map
            .find(object)
            .and_then(|block| blocks.object(block, VOLUME));
        let name = volume.as_deref().map(volume_name).unwrap_or_default();
        let files = volume.and_then(|volume| {
            let reader = Reader::new(&blocks, &volume, transaction, lenient, ctx)?;
            reader.files(&volume)
        });
        match files {
            Err(error) if error.is_fatal() => return Err(error),
            files => {
                names += files.as_ref().map_or(0, |files| files.nodes.len());
                ctx.limits().check_entries(names as u64)?;
                volumes.push((name, files));
            }
        }
    }
    Ok(Some(volumes))
}

fn newest_superblock(blocks: &Blocks, head: &[u8], ctx: &Ctx) -> Result<Vec<u8>> {
    const IS_TREE: u32 = 0x8000_0000;
    const MOST: u32 = 1 << 16;
    let is_valid = |block: &Vec<u8>| block.part(32, 4) == b"NXSB";
    let first = blocks.try_object(0, SUPERBLOCK).filter(is_valid);
    let source = first.as_deref().unwrap_or(head);
    let (count, start) = (source.u32_le(104), source.u64_le(112));
    if count & IS_TREE != 0 {
        let error = "the APFS container keeps its state in a way that is not known here";
        return Err(Error::unsupported_format(error));
    }
    let mut newest = first;
    for index in 0..count.min(MOST) {
        ctx.check_cancelled()?;
        let block = blocks.try_object(start.saturating_add(index.into()), SUPERBLOCK);
        let Some(block) = block.filter(is_valid) else {
            continue;
        };
        let is_newer = |other: &Vec<u8>| block.u64_le(16) > other.u64_le(16);
        if newest.as_ref().is_none_or(is_newer) {
            newest = Some(block);
        }
    }
    newest.ok_or_else(|| Error::checksum("the description of the APFS container is damaged"))
}

fn volume_name(volume: &[u8]) -> String {
    text(volume.part(704, 256))
}

/// Text up to the first zero.
fn text(bytes: &[u8]) -> String {
    let text = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
    String::from_utf8_lossy(text).into_owned()
}

#[derive(Default)]
struct Inode {
    data: u64,
    meta: Metadata,
    /// The format bits of the mode.
    format: u16,
    size: u64,
    /// Not all of the file is stored.
    has_holes: bool,
    is_compressed: bool,
}

/// The value of an attribute, or where it is.
enum Attribute {
    Here(Vec<u8>),
    Stream { number: u64, size: u64 },
}

struct Extent {
    at: u64,
    len: u64,
    block: u64,
}

struct Reader<'a> {
    blocks: &'a Blocks,
    lenient: bool,
    ctx: &'a Ctx,
    has_hashes: bool,
    bytes: u64,
    inodes: HashMap<u64, Inode>,
    /// Folder, name and number of the file.
    names: Vec<(u64, String, u64)>,
    symlinks: HashMap<u64, Attribute>,
    compressed: HashMap<u64, Attribute>,
    resources: HashMap<u64, Attribute>,
    extents: HashMap<u64, Vec<Extent>>,
    damaged: bool,
}

impl<'a> Reader<'a> {
    /// Collect everything about the files of a volume.
    fn new(
        blocks: &'a Blocks,
        volume: &[u8],
        transaction: u64,
        lenient: bool,
        ctx: &'a Ctx,
    ) -> Result<Self> {
        // Volumes that take capital and small letters for the same, or several spellings
        // of an accent.
        const HAS_HASHES: u64 = 1 | 8;
        const IS_UNENCRYPTED: u64 = 1;
        if volume.part(32, 4) != b"APSB" {
            return Err(Error::corrupt("the description of a volume is damaged"));
        }
        if volume.u64_le(264) & IS_UNENCRYPTED == 0 {
            return Err(Error::unsupported_method(
                "the APFS volume is encrypted, which is not supported",
            ));
        }
        let mut reader = Reader {
            blocks,
            lenient,
            ctx,
            has_hashes: volume.u64_le(56) & HAS_HASHES != 0,
            bytes: 0,
            inodes: HashMap::new(),
            names: Vec::new(),
            symlinks: HashMap::new(),
            compressed: HashMap::new(),
            resources: HashMap::new(),
            extents: HashMap::new(),
            damaged: false,
        };
        let map = ObjectMap::read(blocks, volume.u64_le(128), transaction, ctx)?;
        let tree = |root: u64, kind: u32| Tree {
            blocks,
            map: Some(&map),
            root,
            is_physical: is_physical(kind),
            lenient,
        };
        let records = tree(volume.u64_le(136), volume.u32_le(116));
        reader.damaged |= records.walk(ctx, &mut |key, value| reader.record(key, value))?;
        let extents = volume.u64_le(1032);
        if extents != 0 {
            let extents = tree(extents, volume.u32_le(1040));
            reader.damaged |= extents.walk(ctx, &mut |key, value| {
                reader.extent(key.u64_le(0), key.u64_le(8), value)
            })?;
        }
        Ok(reader)
    }

    fn record(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        const INODE: u64 = 3;
        const ATTRIBUTE: u64 = 4;
        const EXTENT: u64 = 8;
        const NAME: u64 = 9;
        const IS_STREAM: u16 = 1;
        let kind = key.u64_le(0) >> 60;
        let number = key.u64_le(0) & ((1 << 60) - 1);
        match kind {
            INODE => {
                self.inodes.insert(number, inode(value));
                self.ctx.limits().check_entries(self.inodes.len() as u64)?;
                self.count(200)
            }
            ATTRIBUTE => {
                let name = key.part(10, key.u16_le(8).into());
                let attributes = match name.strip_suffix(b"\0").unwrap_or(name) {
                    SYMLINK_ATTRIBUTE => &mut self.symlinks,
                    RESOURCE_FORK => &mut self.resources,
                    name if name == decmpfs::ATTRIBUTE.as_bytes() => &mut self.compressed,
                    _ => return Ok(()),
                };
                let data = value.part(4, value.u16_le(2).into());
                let attribute = match value.u16_le(0) & IS_STREAM {
                    0 => Attribute::Here(data.to_vec()),
                    _ => Attribute::Stream {
                        number: data.u64_le(0),
                        size: data.u64_le(8),
                    },
                };
                attributes.insert(number, attribute);
                self.count(value.len() as u64 + 50)
            }
            EXTENT => self.extent(number, key.u64_le(8), value),
            NAME => {
                const LEN: u32 = 0x3ff;
                let name = match self.has_hashes {
                    true => key.part(12, (key.u32_le(8) & LEN) as usize),
                    false => key.part(10, key.u16_le(8).into()),
                };
                self.names.push((number, text(name), value.u64_le(0)));
                self.ctx.limits().check_entries(self.names.len() as u64)?;
                self.count(name.len() as u64 + 50)
            }
            _ => Ok(()),
        }
    }

    fn extent(&mut self, number: u64, at: u64, value: &[u8]) -> Result<()> {
        const LEN: u64 = (1 << 56) - 1;
        self.extents.entry(number).or_default().push(Extent {
            at,
            len: value.u64_le(0) & LEN,
            block: value.u64_le(8),
        });
        self.count(mem::size_of::<Extent>() as u64)
    }

    /// Keep an eye on the memory.
    fn count(&mut self, bytes: u64) -> Result<()> {
        self.bytes += bytes;
        self.ctx.limits().check_decoder_memory(self.bytes)
    }

    fn damage(&mut self, error: Error) -> Result<()> {
        if !self.lenient || error.is_fatal() {
            return Err(error);
        }
        self.damaged = true;
        Ok(())
    }

    /// The pieces of the data with this number.
    fn pieces(&mut self, number: u64, size: u64, may_have_holes: bool) -> Result<Vec<Piece>> {
        let extents = self.extents.get(&number).into_iter().flatten();
        let mut pieces = Vec::new();
        let mut end = 0;
        let mut missing = 0;
        for extent in extents {
            let overlap = end > extent.at;
            if overlap {
                return Err(Error::corrupt("two parts of a file are at the same place"));
            }
            if extent.at >= size {
                break;
            }
            if extent.at > end {
                missing += extent.at - end;
                pieces.push(Piece::Zeros {
                    len: extent.at - end,
                });
            }
            let len = extent.len.min(size - extent.at);
            pieces.push(match extent.block {
                0 => Piece::Zeros { len },
                block => Piece::Data {
                    at: block.saturating_mul(self.blocks.len as u64),
                    len,
                },
            });
            end = extent.at + len;
        }
        if end < size {
            missing += size - end;
            pieces.push(Piece::Zeros { len: size - end });
        }
        if missing > 0 && !may_have_holes {
            return Err(Error::corrupt("it is not known where all of the file is"));
        }
        // Any number of files can refer to the same extents.
        self.count(mem::size_of_val(&pieces[..]) as u64)?;
        Ok(pieces)
    }

    fn open(&mut self, attribute: Attribute) -> Result<SharedSource> {
        Ok(match attribute {
            Attribute::Here(data) => Arc::new(data),
            Attribute::Stream { number, size } => {
                let pieces = self.pieces(number, size, false)?;
                Arc::new(Extents::new(Arc::clone(&self.blocks.image), pieces)?)
            }
        })
    }

    fn files(mut self, volume: &[u8]) -> Result<Files> {
        if !self.inodes.contains_key(&ROOT) {
            self.damage(Error::corrupt("the root folder of the volume is missing"))?;
        }
        for extents in self.extents.values_mut() {
            extents.sort_by_key(|extent| extent.at);
        }
        let mut names = mem::take(&mut self.names);
        names.sort();
        let mut objects = Vec::with_capacity(names.len());
        let mut known = HashMap::with_capacity(names.len());
        let mut links = Vec::with_capacity(names.len());
        for (parent, name, number) in names {
            let object = match known.get(&number) {
                Some(&object) => object,
                None => {
                    let Some(inode) = self.inodes.remove(&number) else {
                        self.damage(Error::corrupt("a name in the image belongs to no file"))?;
                        continue;
                    };
                    objects.push(self.object(number, inode)?);
                    known.insert(number, objects.len() - 1);
                    objects.len() - 1
                }
            };
            // The two characters are swapped in programs for people.
            let name = Name::Text(name.replace('/', ":"));
            links.push(Link {
                parent,
                name,
                object,
            });
        }
        let (nodes, is_incomplete) = folders::list(links, objects, ROOT, self.lenient, self.ctx)?;
        Ok(Files {
            nodes,
            label: Some(volume_name(volume)).filter(|name| !name.is_empty()),
            variant: "APFS".to_owned(),
            damaged: self.damaged || is_incomplete,
        })
    }

    fn object(&mut self, number: u64, inode: Inode) -> Result<Object> {
        const FOLDER: u16 = 0x4000;
        const SYMLINK: u16 = 0xa000;
        const REGULAR: u16 = 0x8000;
        const MAX_TARGET_LEN: u64 = 16 << 10;
        let mut object = Object::new(inode.meta);
        match inode.format {
            FOLDER => {
                object.meta.kind = EntryKind::Directory;
                object.folder = Some(number);
                return Ok(object);
            }
            SYMLINK => {
                let missing = || Error::corrupt("the target of a link is missing");
                let target = match self.symlinks.remove(&number) {
                    Some(target) => self.open(target),
                    None => Err(missing()),
                };
                let target = target.and_then(|target| match target.size() {
                    len @ 0..=MAX_TARGET_LEN => target.read_vec_at(0, len as usize),
                    _ => Err(missing()),
                });
                match target {
                    Ok(target) => {
                        self.count(target.len() as u64)?;
                        object.target = Some(Name::Text(text(&target)));
                    }
                    Err(error) if error.is_fatal() => return Err(error),
                    Err(error) => object.content = Content::Unreadable(error),
                }
                return Ok(object);
            }
            REGULAR | 0 => {}
            _ => {
                object.meta.kind = EntryKind::Special;
                return Ok(object);
            }
        }
        if let Some(attribute) = self.compressed.remove(&number) {
            if let Err(error) = self.compressed_file(number, attribute, &mut object) {
                if error.is_fatal() {
                    return Err(error);
                }
                object.content = Content::Unreadable(error);
            }
            return Ok(object);
        }
        object.size = Some(inode.size);
        object.method = Some("Store");
        if inode.is_compressed && inode.size == 0 {
            object.content = Content::Unreadable(decmpfs::missing());
            return Ok(object);
        }
        object.content = match self.pieces(inode.data, inode.size, inode.has_holes) {
            Err(error) if error.is_fatal() => return Err(error),
            Err(error) => Content::Unreadable(error),
            Ok(pieces) => match *pieces {
                [] => Content::Nothing,
                [Piece::Data { at, len }] => Content::Piece { at, len },
                _ => Content::Pieces(Extents::new(Arc::clone(&self.blocks.image), pieces)?),
            },
        };
        Ok(object)
    }

    fn compressed_file(
        &mut self,
        number: u64,
        attribute: Attribute,
        object: &mut Object,
    ) -> Result<()> {
        const MOST: u64 = 1 << 20;
        let attribute = self.open(attribute)?;
        let len = attribute.size().min(MOST) as usize;
        let attribute = attribute.read_vec_at(0, len)?;
        let header = decmpfs::Header::read(&attribute)?;
        object.size = Some(header.size);
        object.method = header.method_name();
        let (at, packed): (u64, SharedSource) = if header.is_in_resource_fork() {
            let missing = || Error::corrupt("the content of a compressed file is missing");
            let fork = self.resources.remove(&number).ok_or_else(missing)?;
            let at = match fork {
                Attribute::Stream { number, .. } => {
                    let extents = self
                        .extents
                        .get(&number)
                        .and_then(|extents| extents.first());
                    extents.map_or(0, |extent| extent.block)
                }
                Attribute::Here(_) => 0,
            };
            (at.saturating_mul(self.blocks.len as u64), self.open(fork)?)
        } else {
            let packed = attribute.part(decmpfs::HEADER_LEN, usize::MAX);
            (0, Arc::new(packed.to_vec()))
        };
        object.packed_size = Some(packed.size());
        object.content = Content::made(at, move || header.open(Arc::clone(&packed)));
        Ok(())
    }
}

fn inode(value: &[u8]) -> Inode {
    const FIELDS_AT: usize = 92;
    const DATA_STREAM: u8 = 8;
    const SPARSE_BYTES: u8 = 13;
    const IS_SPARSE: u64 = 0x200;
    const IS_COMPRESSED: u32 = 0x20;
    let mode = value.u16_le(80);
    let mut inode = Inode {
        data: value.u64_le(8),
        meta: Metadata {
            modified: time(value.u64_le(24)),
            created: time(value.u64_le(16)),
            accessed: time(value.u64_le(40)),
            unix_mode: Some(u32::from(mode & 0o7777)),
            uid: Some(value.u32_le(72)),
            gid: Some(value.u32_le(76)),
            ..Metadata::default()
        },
        format: mode & 0xf000,
        size: 0,
        has_holes: value.u64_le(48) & IS_SPARSE != 0,
        is_compressed: value.u32_le(68) & IS_COMPRESSED != 0,
    };
    let count = usize::from(value.u16_le(FIELDS_AT)).min(value.len() / 4);
    let mut at = FIELDS_AT + 4 + 4 * count;
    for index in 0..count {
        let field = value.part(FIELDS_AT + 4 + 4 * index, 4);
        match field.byte(0) {
            DATA_STREAM => inode.size = value.u64_le(at),
            SPARSE_BYTES => inode.has_holes = true,
            _ => {}
        }
        at += usize::from(field.u16_le(2)).next_multiple_of(8);
    }
    inode
}

fn time(nanoseconds: u64) -> Option<Timestamp> {
    const SECOND: u64 = 1_000_000_000;
    if nanoseconds == 0 {
        return None;
    }
    let seconds = i64::try_from(nanoseconds / SECOND).ok()?;
    from_unix_nanos(seconds, (nanoseconds % SECOND) as u32)
}
