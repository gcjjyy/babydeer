//! Superblock, inodes and folders.

use std::{collections::HashMap, sync::Arc};

use babydeer_core::{
    Ctx, Error, Result,
    format::Confidence,
    source::{SharedSource, SourceExt},
};

use super::{compression::Compression, metadata::Metadata};
use crate::fields::Fields;

pub(super) const MAGIC: &[u8] = b"hsqs";
const OLD_MAGIC: &[u8] = b"sqsh";
const SUPERBLOCK_LEN: usize = 96;
/// Instead of the number of a fragment block, or of the position of a table.
const NONE: u32 = u32::MAX;
const NO_TABLE: u64 = u64::MAX;

const NOT_COMPRESSED: u32 = 1 << 24;

/// Longer paths are of no use to anybody, but take up a lot of memory.
const MAX_DEPTH: usize = 1024;

/// Whether `head` is the beginning of an image.
pub(super) fn recognise(head: &[u8]) -> Option<Confidence> {
    let is_new = head.starts_with(MAGIC);
    if !is_new && !head.starts_with(OLD_MAGIC) {
        return None;
    }
    let is_known = Superblock::parse(head).is_ok();
    Some(match is_known {
        true => Confidence::CERTAIN,
        false => Confidence::STRONG,
    })
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Superblock {
    pub block_len: usize,
    fragments: u32,
    pub compression: Compression,
    owners: u16,
    root: u64,
    pub len: u64,
    owner_table: u64,
    inode_table: u64,
    folder_table: u64,
    fragment_table: u64,
}

impl Superblock {
    pub fn parse(head: &[u8]) -> Result<Self> {
        if head.starts_with(OLD_MAGIC) {
            let message = "SquashFS images with the most significant byte first are not supported";
            return Err(Error::unsupported_format(message));
        }
        let damaged = || Error::corrupt("the header of the SquashFS image is damaged");
        let head = head.get(..SUPERBLOCK_LEN).ok_or_else(damaged)?;
        let version = (head.u16_le(28), head.u16_le(30));
        if version != (4, 0) {
            let message = format!("SquashFS {}.{} is not supported", version.0, version.1);
            return Err(Error::unsupported_format(message));
        }
        let number = head.u16_le(20);
        let compression = Compression::new(number).ok_or_else(|| {
            let message = format!("compression method {number} of SquashFS is not known");
            Error::unsupported_method(message)
        })?;
        let block_len = head.u32_le(12);
        if !block_len.is_power_of_two() || !(4 << 10..=1 << 20).contains(&block_len) {
            return Err(damaged());
        }
        Ok(Superblock {
            block_len: block_len as usize,
            fragments: head.u32_le(16),
            compression,
            owners: head.u16_le(26),
            root: head.u64_le(32),
            len: head.u64_le(40),
            owner_table: head.u64_le(48),
            inode_table: head.u64_le(64),
            folder_table: head.u64_le(72),
            fragment_table: head.u64_le(80),
        })
    }
}

/// A block of data.
#[derive(Debug, Clone, Copy)]
pub(super) struct Extent {
    pub at: u64,
    /// Length and whether it is compressed.
    word: u32,
}

impl Extent {
    pub fn new(at: u64, word: u32) -> Self {
        Extent { at, word }
    }

    pub fn len(self) -> usize {
        (self.word & (NOT_COMPRESSED - 1)) as usize
    }

    pub fn is_compressed(self) -> bool {
        self.word & NOT_COMPRESSED == 0
    }
}

/// Where the content of a file is.
#[derive(Debug)]
pub(super) struct Content {
    pub at: u64,
    pub size: u64,
    pub blocks: Vec<u32>,
    /// Number of the fragment block, and the place in it.
    pub fragment: Option<(u32, u32)>,
}

#[derive(Debug, Clone)]
pub(super) enum Kind {
    Folder,
    File(Arc<Content>),
    Link(Vec<u8>),
    /// Another name for the node with this number.
    Again(usize),
    Special,
}

#[derive(Debug)]
struct Inode {
    kind: Kind,
    mode: u16,
    owner: (u16, u16),
    time: u32,
    /// Folders: block, place in it, size.
    listing: (u32, u16, u32),
}

/// A file or folder.
#[derive(Debug)]
pub(super) struct Node {
    pub path: Vec<u8>,
    pub kind: Kind,
    pub mode: u16,
    pub user: Option<u32>,
    pub group: Option<u32>,
    pub time: u32,
}

/// Everything that is known about an image before its files are read.
pub(super) struct Tree {
    pub nodes: Vec<Node>,
    pub fragments: Vec<Extent>,
    /// The first thing that could not be read, if there was something.
    pub damage: Option<Error>,
}

impl Tree {
    /// With `is_lenient`, whatever is damaged is left out.
    pub fn read(
        source: &SharedSource,
        superblock: &Superblock,
        is_lenient: bool,
        ctx: &Ctx,
    ) -> Result<Tree> {
        let mut damage = None;
        let mut tolerate = |error: Error| match is_lenient && !error.is_fatal() {
            true => {
                damage.get_or_insert(error);
                Ok(())
            }
            false => Err(error),
        };
        let mut metadata = Metadata::new(source, superblock.compression, ctx);

        let mut table = |at: u64, count: u32, size: usize| match count {
            0 => Ok(Vec::new()),
            _ if at == NO_TABLE => Err(Error::corrupt("a table of the image is missing")),
            _ => metadata.table(at, count as usize, size),
        };
        let owners = table(superblock.owner_table, superblock.owners.into(), 4);
        let owners = owners.or_else(|e| tolerate(e).map(|()| Vec::new()))?;
        let fragments = table(superblock.fragment_table, superblock.fragments, 16);
        let fragments = fragments.or_else(|e| tolerate(e).map(|()| Vec::new()))?;
        let fragments = fragments.as_chunks::<16>().0.iter();
        let fragments = fragments.map(|record| Extent::new(record.u64_le(0), record.u32_le(8)));
        let fragments = fragments.collect();
        let owner = |number: u16| {
            let owner = owners.as_chunks::<4>().0.get(usize::from(number));
            owner.map(|owner| u32::from_le_bytes(*owner))
        };

        let mut nodes: Vec<Node> = Vec::new();
        // By their references. All names of a file have the same one.
        let mut known: HashMap<u64, usize> = HashMap::new();
        let root = superblock.inode(&mut metadata, superblock.root)?;
        known.insert(superblock.root, usize::MAX);
        let listing = superblock.folder(&mut metadata, &root)?;
        // The folders on the way to the current one, with what is left of them.
        let mut open = vec![(Vec::new(), listing.into_iter())];
        while let Some((folder, names)) = open.last_mut() {
            let Some((name, reference)) = names.next() else {
                open.pop();
                continue;
            };
            ctx.check_cancelled()?;
            let mut path = folder.clone();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend(name);
            let index = nodes.len();
            let mut inode = match superblock.inode(&mut metadata, reference) {
                Ok(inode) => inode,
                Err(e) => {
                    tolerate(e)?;
                    continue;
                }
            };
            let is_folder = matches!(inode.kind, Kind::Folder);
            let first = *known.entry(reference).or_insert(index);
            if is_folder && (first != index || open.len() >= MAX_DEPTH) {
                let message = "a folder of the image contains itself, or is too deep";
                tolerate(Error::corrupt(message))?;
                continue;
            }
            if first != index {
                inode.kind = Kind::Again(first);
            }
            metadata.take_memory(path.len() + size_of::<Node>())?;
            ctx.limits().check_entries(index as u64 + 1)?;
            if is_folder {
                let listing = superblock.folder(&mut metadata, &inode);
                let listing = listing.or_else(|e| tolerate(e).map(|()| Vec::new()))?;
                open.push((path.clone(), listing.into_iter()));
            }
            nodes.push(Node {
                path,
                kind: inode.kind,
                mode: inode.mode,
                user: owner(inode.owner.0),
                group: owner(inode.owner.1),
                time: inode.time,
            });
        }
        Ok(Tree {
            nodes,
            fragments,
            damage,
        })
    }
}

impl Superblock {
    fn inode(&self, metadata: &mut Metadata<'_>, reference: u64) -> Result<Inode> {
        let at = position(self.inode_table, reference >> 16)?;
        let mut cursor = metadata.cursor(at, reference as u16)?;
        let head = cursor.bytes(16)?;
        let mut listing = (0, 0, 0);
        let kind = match head.u16_le(0) {
            1 => {
                let rest = cursor.bytes(16)?;
                listing = (rest.u32_le(0), rest.u16_le(10), rest.u16_le(8).into());
                Kind::Folder
            }
            8 => {
                let rest = cursor.bytes(24)?;
                listing = (rest.u32_le(8), rest.u16_le(18), rest.u32_le(4));
                Kind::Folder
            }
            number @ (2 | 9) => {
                let (at, size, fragment, place) = match number {
                    2 => {
                        let rest = cursor.bytes(16)?;
                        let at = rest.u32_le(0).into();
                        (at, rest.u32_le(12).into(), rest.u32_le(4), rest.u32_le(8))
                    }
                    _ => {
                        let rest = cursor.bytes(40)?;
                        let (at, size) = (rest.u64_le(0), rest.u64_le(8));
                        (at, size, rest.u32_le(28), rest.u32_le(32))
                    }
                };
                let block_len = self.block_len as u64;
                let count = match fragment {
                    NONE => size.div_ceil(block_len),
                    _ => size / block_len,
                };
                let count = usize::try_from(count);
                let count = count.map_err(|_| Error::corrupt("a file is impossibly large"))?;
                Kind::File(Arc::new(Content {
                    at,
                    size,
                    blocks: cursor.numbers(count)?,
                    fragment: (fragment != NONE && size % block_len != 0)
                        .then_some((fragment, place)),
                }))
            }
            3 | 10 => {
                let len = cursor.bytes(8)?.u32_le(4);
                if len > 1 << 16 {
                    return Err(Error::corrupt("a link of the image has no sensible target"));
                }
                Kind::Link(cursor.bytes(len as usize)?)
            }
            4..=7 | 11..=14 => Kind::Special,
            _ => return Err(Error::corrupt("the image has a file of an unknown kind")),
        };
        Ok(Inode {
            kind,
            mode: head.u16_le(2),
            owner: (head.u16_le(4), head.u16_le(6)),
            time: head.u32_le(8),
            listing,
        })
    }

    /// Names in a folder, with references to their inodes.
    fn folder(&self, metadata: &mut Metadata<'_>, inode: &Inode) -> Result<Vec<(Vec<u8>, u64)>> {
        if !matches!(inode.kind, Kind::Folder) {
            return Err(Error::corrupt("the image has no top folder"));
        }
        let (block, place, size) = inode.listing;
        let mut names = Vec::new();
        let Some(mut left) = size.checked_sub(3).filter(|size| *size > 0) else {
            return Ok(names);
        };
        let damaged = || Error::corrupt("a folder of the image is damaged");
        let mut cursor = metadata.cursor(position(self.folder_table, block.into())?, place)?;
        while left > 0 {
            let head = cursor.bytes(12)?;
            left = left.checked_sub(12).ok_or_else(damaged)?;
            let count = head.u32_le(0);
            let block = u64::from(head.u32_le(4));
            if count > 255 {
                return Err(damaged());
            }
            let mut taken = 0;
            for _ in 0..=count {
                let head = cursor.bytes(8)?;
                let len = u32::from(head.u16_le(6)) + 1;
                left = left.checked_sub(8 + len).ok_or_else(damaged)?;
                let name = cursor.bytes(len as usize)?;
                taken += name.len() + size_of::<(Vec<u8>, u64)>();
                names.push((name, block << 16 | u64::from(head.u16_le(0))));
            }
            // Short names take up much more in memory than in the image.
            cursor.take_memory(taken)?;
        }
        Ok(names)
    }
}

fn position(table: u64, offset: u64) -> Result<u64> {
    let position = table.checked_add(offset);
    position.ok_or_else(|| Error::corrupt("the file list refers to a wrong place"))
}

/// Find the image in an AppImage.
pub(super) fn find_in_program(source: &SharedSource) -> Result<u64> {
    /// How far to look if it is not where it should be.
    const SEARCH_LEN: usize = 4 << 20;
    let is_image = |head: &[u8]| Superblock::parse(head).is_ok();

    let end = babydeer_core::engine::program_end(source).unwrap_or(0);
    let data = source.read_up_to_at(end, SEARCH_LEN)?;
    if data.starts_with(b"DWARFS") {
        let message = "the content of the AppImage is a DwarFS image, which is not supported";
        return Err(Error::unsupported_format(message));
    }
    let mut starts = data.windows(SUPERBLOCK_LEN).enumerate();
    let found = starts.find(|(_, head)| head.starts_with(MAGIC) && is_image(head));
    match found {
        Some((at, _)) => Ok(end + at as u64),
        None => Err(Error::corrupt("there is no SquashFS image in the AppImage")),
    }
}
