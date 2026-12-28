//! Reading the files of an image.

use std::{
    io::{self, Read},
    sync::Arc,
};

use babydeer_codecs::parts::PartReader;
use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Limits, Metadata, Result,
    charset::{CodePage, NameDecoder},
    format::OpenOptions,
    mapped::Blocks,
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
    time,
};

use super::image::{Content, Extent, Kind, Superblock, Tree, find_in_program};

/// Files with fewer blocks are not worth the effort of dividing them among threads.
const MIN_PARALLEL: usize = 8;

struct Image {
    info: ArchiveInfo,
    entries: Vec<Entry>,
    contents: Vec<Option<Arc<Content>>>,
    data: Data,
    fragments: Vec<Extent>,
    /// All fragment blocks, one behind the other, each filled up to the size of a block.
    unpacked_fragments: SharedSource,
}

/// The blocks of the image.
#[derive(Clone)]
struct Data {
    source: SharedSource,
    superblock: Superblock,
    limits: Limits,
}

impl Data {
    /// A block that has at most `max` bytes.
    fn block(&self, extent: Extent, max: usize) -> Result<Vec<u8>> {
        // Compression does not make anything much larger.
        if extent.len() > 2 * self.superblock.block_len {
            return Err(Error::corrupt("a block of the image is too large"));
        }
        let data = self.source.read_vec_at(extent.at, extent.len())?;
        let data = match extent.is_compressed() {
            true => self
                .superblock
                .compression
                .unpack(&data, max, &self.limits)?,
            false => data,
        };
        match data.len() > max {
            true => Err(Error::corrupt("a block of the image is too large")),
            false => Ok(data),
        }
    }
}

/// A block of a file, and how much it has to contain.
struct Part(Extent, usize);

impl Data {
    fn part(&self, Part(extent, len): Part) -> Result<Vec<u8>> {
        if extent.len() == 0 {
            return Ok(vec![0; len]);
        }
        let data = self.block(extent, len)?;
        match data.len() == len {
            true => Ok(data),
            false => Err(Error::corrupt("a block is shorter than it should be")),
        }
    }
}

#[derive(Clone)]
pub(super) struct SquashReader(Arc<Image>);

impl SquashReader {
    pub fn open(
        format: &str,
        source: &SharedSource,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Self> {
        let start = match format {
            "appimage" => find_in_program(source)?,
            _ => 0,
        };
        let source = source.slice(start, source.size() - start)?;
        let superblock = Superblock::parse(&source.read_up_to_at(0, 96)?)?;
        let is_cut = superblock.len > source.size();
        if is_cut && !options.lenient {
            return Err(Error::truncated("the SquashFS image ends too early"));
        }
        let tree = Tree::read(&source, &superblock, options.lenient, ctx)?;

        let links = tree.nodes.iter().filter_map(|node| match &node.kind {
            Kind::Link(target) => Some(&target[..]),
            _ => None,
        });
        let names = tree.nodes.iter().map(|node| &node.path[..]).chain(links);
        let decoder = NameDecoder::new(names, options.encoding, options.locale.as_deref());
        let is_unicode = |name: &[u8]| std::str::from_utf8(name).is_ok();
        let has_legacy = tree.nodes.iter().any(|node| !is_unicode(&node.path));

        let mut entries: Vec<Entry> = Vec::with_capacity(tree.nodes.len());
        let mut contents = Vec::with_capacity(tree.nodes.len());
        for (index, node) in tree.nodes.into_iter().enumerate() {
            let content = match &node.kind {
                Kind::File(content) => Some(Arc::clone(content)),
                _ => None,
            };
            let kind = match node.kind {
                Kind::Folder => EntryKind::Directory,
                Kind::File(_) => EntryKind::File,
                Kind::Link(target) => EntryKind::Symlink {
                    target: decoder.decode(&target),
                },
                Kind::Again(first) => match entries.get(first) {
                    Some(first) if first.is_file() => EntryKind::Hardlink {
                        target: first.path.clone(),
                    },
                    // Links and devices can have several names, too.
                    Some(first) => first.meta.kind.clone(),
                    None => EntryKind::Special,
                },
                Kind::Special => EntryKind::Special,
            };
            entries.push(Entry {
                index,
                path: decoder.decode(&node.path),
                meta: Metadata {
                    kind,
                    modified: time::from_unix(node.time.into()),
                    unix_mode: Some(u32::from(node.mode) & 0o7777),
                    uid: node.user,
                    gid: node.group,
                    ..Metadata::default()
                },
                size: content.as_ref().map(|content| content.size),
                packed_size: content.as_ref().and_then(|content| packed_size(content)),
                method: content.as_ref().map(|content| {
                    let is_compressed = |word: &u32| Extent::new(0, *word).is_compressed();
                    let fragment = content.fragment.and_then(|(number, _)| {
                        let fragment = tree.fragments.get(number as usize)?;
                        Some(fragment.is_compressed())
                    });
                    let mut blocks = content.blocks.iter().filter(|word| **word != 0);
                    match blocks.any(is_compressed) || fragment == Some(true) {
                        true => superblock.compression.name().to_owned(),
                        false => "Store".to_owned(),
                    }
                }),
                raw_path: (!is_unicode(&node.path)).then_some(node.path),
                ..Entry::default()
            });
            contents.push(content);
        }

        let data = Data {
            source,
            superblock,
            limits: *ctx.limits(),
        };
        let block_len = superblock.block_len;
        let size = tree.fragments.len() as u64 * block_len as u64;
        let (blocks, extents) = (data.clone(), tree.fragments.clone());
        let unpacked_fragments = Blocks::new(size, block_len, move |index| {
            let extent = extents.get(index).copied();
            let extent = extent.ok_or_else(|| Error::corrupt("a fragment block is missing"))?;
            blocks.block(extent, block_len)
        });
        Ok(SquashReader(Arc::new(Image {
            info: ArchiveInfo {
                format: format.to_owned(),
                variant: Some(format!("SquashFS 4.0, {}", superblock.compression.name())),
                sfx_offset: start,
                damaged: is_cut || tree.damage.is_some(),
                name_encoding: (has_legacy && decoder.code_page() != CodePage::UTF_8)
                    .then(|| decoder.code_page().label()),
                ..ArchiveInfo::default()
            },
            entries,
            contents,
            data,
            fragments: tree.fragments,
            unpacked_fragments: Arc::new(unpacked_fragments),
        })))
    }
}

/// Length of all blocks that belong to the file alone.
fn packed_size(content: &Content) -> Option<u64> {
    let blocks = content.blocks.iter();
    let len = |word: &u32| Extent::new(0, *word).len() as u64;
    let is_shared = content.blocks.is_empty() && content.fragment.is_some();
    (!is_shared).then(|| blocks.map(len).sum())
}

impl Image {
    fn read(&self, content: &Arc<Content>, ctx: &Ctx) -> Result<Box<dyn Read + '_>> {
        let block_len = self.data.superblock.block_len;
        let tail_len = content.size % block_len as u64;
        let tail: Box<dyn Read> = match content.fragment {
            None => Box::new(io::empty()),
            Some((number, place)) => {
                if u64::from(place) + tail_len > block_len as u64 {
                    return Err(Error::corrupt("the end of a file is outside of its block"));
                }
                if number as usize >= self.fragments.len() {
                    return Err(Error::corrupt("a fragment block is missing"));
                }
                let at = u64::from(number) * block_len as u64 + u64::from(place);
                Box::new(self.unpacked_fragments.cursor_at(at, tail_len))
            }
        };
        if content.blocks.is_empty() {
            return Ok(tail);
        }
        let parts = Parts {
            content: Arc::clone(content),
            next: 0,
            at: content.at,
            block_len,
        };
        if content.blocks.len() < MIN_PARALLEL || ctx.threads() == 1 {
            let blocks = OneByOne {
                parts,
                data: &self.data,
                current: io::Cursor::default(),
            };
            return Ok(Box::new(blocks.chain(tail)));
        }
        let data = self.data.clone();
        let blocks = PartReader::new(parts, ctx.threads(), move |part| data.part(part));
        Ok(Box::new(blocks.chain(tail)))
    }
}

/// The blocks of a file.
struct Parts {
    content: Arc<Content>,
    next: usize,
    at: u64,
    block_len: usize,
}

impl Iterator for Parts {
    type Item = Part;

    fn next(&mut self) -> Option<Part> {
        let extent = Extent::new(self.at, *self.content.blocks.get(self.next)?);
        let start = self.next as u64 * self.block_len as u64;
        let len = self.content.size.saturating_sub(start);
        self.next += 1;
        // A position that does not exist is noticed when the block is read.
        self.at = self.at.saturating_add(extent.len() as u64);
        Some(Part(extent, len.min(self.block_len as u64) as usize))
    }
}

/// Unpacks the blocks of a file without any help.
struct OneByOne<'a> {
    parts: Parts,
    data: &'a Data,
    current: io::Cursor<Vec<u8>>,
}

impl Read for OneByOne<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.current.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            match self.parts.next() {
                Some(part) => self.current = io::Cursor::new(self.data.part(part)?),
                None => return Ok(0),
            }
        }
    }
}

impl ArchiveReader for SquashReader {
    fn info(&self) -> &ArchiveInfo {
        &self.0.info
    }

    fn entries(&self) -> &[Entry] {
        &self.0.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let image = &*self.0;
        let all = 0..image.entries.len();
        let mut wanted: Vec<usize> = all.filter(|&index| selection.contains(index)).collect();
        // In the order of the image. The end of a file is not far from its beginning.
        wanted.sort_by_key(|&index| match image.contents[index].as_deref() {
            None => (0, 0),
            Some(content) if !content.blocks.is_empty() => (content.at, 0),
            Some(content) => content.fragment.map_or((0, 0), |(number, place)| {
                let fragment = image.fragments.get(number as usize);
                (fragment.map_or(0, |extent| extent.at), place)
            }),
        });
        for index in wanted {
            ctx.check_cancelled()?;
            let entry = &image.entries[index];
            let data = match &image.contents[index] {
                None => Ok(Box::new(io::empty()) as _),
                Some(content) => image.read(content, ctx).map(|data| {
                    let data = VerifyingReader::new(data, Some(content.size), None);
                    Box::new(data) as _
                }),
            };
            if deliver(sink, entry, data)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(self.clone()))
    }

    /// Small files in the same fragment block should be unpacked by the same thread.
    fn block(&self, index: usize) -> usize {
        let content = self.0.contents.get(index).and_then(Option::as_ref);
        match content {
            Some(content) if content.blocks.is_empty() => match content.fragment {
                Some((number, _)) => self.0.entries.len().saturating_add(number as usize),
                None => index,
            },
            _ => index,
        }
    }
}
