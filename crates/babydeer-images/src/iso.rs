//! ISO 9660, the file system of CDs and DVDs, with its extensions.
//!
//! Based on [ECMA-119](https://ecma-international.org/publications-and-standards/standards/ecma-119/),
//! which is the same text as ISO 9660, and on Microsoft's Joliet specification.
//!
//! # Layout
//!
//! A sector has 2048 bytes. The first 16 are free for boot loaders. From there on every
//! sector is a *volume descriptor*, until one of type 255 ends the list. Numbers are
//! stored twice, first little-endian and then big-endian ("both" in the tables).
//!
//! | Volume descriptor | |
//! |---|---|
//! | 0 u8 | type: 0 boot record, 1 primary, 2 supplementary, 255 end |
//! | 1 | `CD001` |
//! | 6 u8 | version: 1, or 2 for the supplementary one of ISO 9660:1999 |
//! | 40, 32 bytes | label |
//! | 80 both u32 | size of the volume in blocks |
//! | 88, 32 bytes | in supplementary ones the character set: `%/@`, `%/C` or `%/E` for Joliet |
//! | 128 both u16 | length of a block, nearly always 2048 |
//! | 132 | size and places of the path tables, a second index of the folders that is not needed for reading |
//! | 156, 34 bytes | record of the root folder |
//! | 813, 17 bytes | time of creation, followed by those of the last change, expiration and coming into effect |
//!
//! Every primary or supplementary descriptor has a tree of folders of its own, while
//! the data of the files is shared. That is how one disc serves old systems with short
//! names, Windows with Joliet names in UTF-16, and Unix with Rock Ridge, which hides
//! names and permissions behind the records of the primary tree (see [`rock_ridge`]).
//! A folder is a list of records. None of them crosses the border of a sector; a zero
//! where the length should be means that the next one is in the next sector.
//!
//! | Record of a file or folder | |
//! |---|---|
//! | 0 u8 | length of the record |
//! | 1 u8 | blocks of extended attributes in front of the data |
//! | 2 both u32 | first block of the data |
//! | 10 both u32 | length of the data in bytes |
//! | 18, 7 bytes | time: year since 1900, month, day, hour, minute, second, distance from UTC in quarters of an hour |
//! | 25 u8 | flags: 1 hidden, 2 folder, 4 resource fork of a Mac file, 0x80 the file goes on in the next record |
//! | 26 u8, 27 u8 | unit and gap of interleaved files |
//! | 32 u8 | length of the name |
//! | 33 | name, followed by a zero if its length is even. The first two records of a folder have the names 0 and 1; they stand for the folder itself and the one above |
//! | | system use: the place for Rock Ridge |
//!
//! The 32 bits of a length are not enough for files of 4 GiB and more. These have
//! several records with the same name, one for each piece.
//!
//! Discs written in several sessions have a complete set of descriptors in each of
//! them, 16 sectors behind its beginning. The last one counts. Block numbers always
//! refer to the whole disc.

pub(crate) mod boot;
pub(crate) mod rock_ridge;
pub(crate) mod write;
mod zisofs;

use std::{
    cell::Cell,
    collections::HashSet,
    io::{BufReader, Read},
    sync::Arc,
};

use babydeer_core::{
    Ctx, EntryKind, Error, Result,
    mapped::{Extents, Piece},
    source::{SharedSource, SourceExt},
    time::Timestamp,
};

use self::rock_ridge::{Packing, RockRidge};
use crate::{
    fields::{Civil, Fields, trimmed, utf16_be},
    optical::{Disc, Part, Sectors},
    volume::{Content, Files, Name, Node},
};

pub(crate) const SECTOR: u64 = 2048;

/// Where the volume descriptors of a session begin.
pub(crate) const FIRST_DESCRIPTOR: u64 = 16;

const MAX_DESCRIPTORS: u64 = 256;

/// Deeper trees are only made to do harm.
const MAX_DEPTH: usize = 256;

const HIDDEN: u8 = 0x01;
const FOLDER: u8 = 0x02;
const ASSOCIATED: u8 = 0x04;
const CONTINUED: u8 = 0x80;

/// A number that is stored in both byte orders. Some programs got the second one wrong,
/// a few left out the first.
fn both_u32(record: &[u8], at: usize) -> u32 {
    match record.u32_le(at) {
        0 => record.u32_be(at + 4),
        number => number,
    }
}

/// The seven bytes of a time in a record.
fn short_time(time: &[u8]) -> Option<Timestamp> {
    Civil {
        year: 1900 + i64::from(time.byte(0)),
        month: time.byte(1),
        day: time.byte(2),
        hour: time.byte(3),
        minute: time.byte(4),
        second: time.byte(5),
        nanosecond: 0,
        minutes_east: Some(quarters(time.byte(6))),
    }
    .timestamp()
}

/// The 17 bytes of a time in a volume descriptor: digits and the distance from UTC.
fn long_time(time: &[u8]) -> Option<Timestamp> {
    let number = |at: usize, len: usize| {
        let digits = time.get(at..at + len)?;
        digits.iter().try_fold(0, |number: i64, digit| {
            digit
                .is_ascii_digit()
                .then(|| number * 10 + i64::from(digit - b'0'))
        })
    };
    let part = |at| number(at, 2).and_then(|n| u8::try_from(n).ok());
    Civil {
        year: number(0, 4)?,
        month: part(4)?,
        day: part(6)?,
        hour: part(8)?,
        minute: part(10)?,
        second: part(12)?,
        nanosecond: u32::from(part(14)?) * 10_000_000,
        minutes_east: Some(quarters(time.byte(16))),
    }
    .timestamp()
}

/// The distance from UTC in minutes. genisoimage stores a whole day for times after 2037,
/// which are in UTC.
fn quarters(offset: u8) -> i32 {
    match offset.cast_signed() {
        offset @ -48..=56 => i32::from(offset) * 15,
        _ => 0,
    }
}

/// A stretch of the image in bytes.
#[derive(Clone, Copy, Debug)]
struct Extent {
    at: u64,
    len: u64,
}

/// One entry of a folder. It may be followed by whatever is behind it in the sector.
#[derive(Clone, Copy)]
struct Record<'a>(&'a [u8]);

impl<'a> Record<'a> {
    fn new(sector: &'a [u8]) -> Option<Self> {
        let record = sector.get(..usize::from(sector.byte(0)))?;
        let name_end = 33 + usize::from(record.byte(32));
        (record.len() >= 34 && record.len() >= name_end).then_some(Record(record))
    }

    fn extent(self, block_len: u64) -> Extent {
        // Attributes in front of the data are not counted in its length.
        let block = u64::from(both_u32(self.0, 2)) + u64::from(self.0.byte(1));
        Extent {
            at: block * block_len,
            len: both_u32(self.0, 10).into(),
        }
    }

    fn time(self) -> Option<Timestamp> {
        short_time(self.0.part(18, 7))
    }

    fn has(self, flag: u8) -> bool {
        self.0.byte(25) & flag != 0
    }

    fn is_interleaved(self) -> bool {
        self.0.byte(26) != 0
    }

    fn name(self) -> &'a [u8] {
        &self.0[33..33 + usize::from(self.0[32])]
    }

    fn system_use(self) -> &'a [u8] {
        let name_len = usize::from(self.0[32]);
        let start = 33 + name_len + (name_len + 1) % 2;
        self.0.get(start..).unwrap_or_default()
    }
}

/// One of the trees of folders a disc can have.
#[derive(Debug)]
struct Tree {
    block_len: u64,
    root: Extent,
    label: Vec<u8>,
}

impl Tree {
    fn new(descriptor: &[u8]) -> Result<Self> {
        let block_len = u64::from(descriptor.u16_le(128));
        if !(512..=SECTOR).contains(&block_len) || !block_len.is_power_of_two() {
            return Err(Error::corrupt("a disc with an impossible block length"));
        }
        let root = Record::new(descriptor.part(156, 34))
            .ok_or_else(|| Error::corrupt("a disc without a root folder"))?;
        Ok(Tree {
            block_len,
            root: root.extent(block_len),
            label: descriptor.part(40, 32).to_vec(),
        })
    }
}

/// What is behind the volume descriptors of a session.
#[derive(Debug)]
pub(crate) struct Descriptors {
    primary: Tree,
    joliet: Option<Tree>,
    /// ISO 9660:1999, a plain tree with fewer restrictions on names.
    enhanced: Option<Tree>,
    /// Where the list of boot images is, see [`boot`].
    pub boot_catalog: Option<u64>,
    /// Files may consist of the larger sectors that Video CDs use, see [`Disc`].
    is_xa: bool,
    /// Size of the volume in bytes.
    size: u64,
}

impl Descriptors {
    /// `None` if there is no ISO 9660 file system in the session that begins with this
    /// sector.
    ///
    /// A damaged supplementary one is left out if `lenient` is set, as there is still the
    /// primary one.
    pub fn read(image: &SharedSource, session: u64, lenient: bool) -> Result<Option<Self>> {
        let mut primary: Option<Vec<u8>> = None;
        let mut joliet = None;
        let mut enhanced = None;
        let mut boot_catalog = None;
        let first = session + FIRST_DESCRIPTOR;
        for sector in first..first + MAX_DESCRIPTORS {
            let descriptor = image.read_up_to_at(sector * SECTOR, SECTOR as usize)?;
            if descriptor.part(1, 5) != b"CD001" {
                break;
            }
            match descriptor.byte(0) {
                0 if descriptor.part(7, 23) == b"EL TORITO SPECIFICATION" => {
                    boot_catalog = Some(u64::from(descriptor.u32_le(71)) * SECTOR);
                }
                1 if primary.is_none() => primary = Some(descriptor),
                2 if matches!(descriptor.part(88, 3), b"%/@" | b"%/C" | b"%/E") => {
                    joliet = joliet.or(Some(descriptor));
                }
                2 if descriptor.byte(6) == 2 => enhanced = enhanced.or(Some(descriptor)),
                255 => break,
                _ => {}
            }
        }
        let Some(primary) = primary else {
            return Ok(None);
        };
        let supplementary = |found: Option<Vec<u8>>| match found.map(|d| Tree::new(&d)) {
            Some(Err(_)) if lenient => Ok(None),
            tree => tree.transpose(),
        };
        let is_xa = primary.part(1024, 8) == b"CD-XA001";
        let blocks = u64::from(both_u32(&primary, 80));
        let primary = Tree::new(&primary)?;
        Ok(Some(Descriptors {
            size: blocks * primary.block_len,
            primary,
            joliet: supplementary(joliet)?,
            enhanced: supplementary(enhanced)?,
            boot_catalog,
            is_xa,
        }))
    }

    /// The sector behind the volume.
    pub fn end(&self) -> u64 {
        self.size.div_ceil(SECTOR)
    }

    /// The sector of the root folder.
    pub fn root(&self) -> u64 {
        self.primary.root.at / SECTOR
    }

    /// The label as people wrote it, if it says anything.
    fn label(&self) -> Option<String> {
        let joliet = self.joliet.as_ref().map(|tree| utf16_be(&tree.label));
        let primary = || String::from_utf8_lossy(trimmed(&self.primary.label)).into_owned();
        let label = joliet.filter(|label| !label.trim().is_empty());
        let label = label.unwrap_or_else(primary);
        Some(label.trim().to_owned()).filter(|label| !label.is_empty())
    }
}

/// Read the best tree of a disc.
pub(crate) fn read(
    disc: &Disc,
    descriptors: &Descriptors,
    lenient: bool,
    ctx: &Ctx,
) -> Result<Files> {
    let walk = |tree: &Tree, names| Walk {
        disc,
        ctx,
        lenient,
        block_len: tree.block_len,
        names,
        is_xa: descriptors.is_xa,
        nodes: Vec::new(),
        visited: HashSet::new(),
        folder_bytes: 0,
        area_bytes: Cell::new(0),
        text_bytes: 0,
        has_moved: false,
        damaged: false,
    };
    let primary = &descriptors.primary;
    let skip = walk(primary, Names::Plain).find_rock_ridge(primary.root)?;
    let (mut found, mut variant) = (None, "ISO 9660");
    if let Some(skip) = skip {
        let files = walk(primary, Names::RockRidge { skip }).tree(primary.root)?;
        // Nobody knows the encoding of Rock Ridge names unless it is UTF-8.
        let is_readable = files.nodes.iter().all(|node| match &node.name {
            Name::Raw(raw) => std::str::from_utf8(raw).is_ok(),
            Name::Text(_) => true,
        });
        if is_readable || descriptors.joliet.is_none() {
            (found, variant) = (Some(files), rock_ridge::NAME);
        }
    }
    let walk = match (found, &descriptors.joliet, &descriptors.enhanced) {
        (Some(found), _, _) => found,
        (None, Some(joliet), _) => {
            variant = "ISO 9660, Joliet";
            walk(joliet, Names::Joliet).tree(joliet.root)?
        }
        (None, None, Some(enhanced)) => {
            variant = "ISO 9660:1999";
            walk(enhanced, Names::Plain).tree(enhanced.root)?
        }
        (None, None, None) => walk(primary, Names::Plain).tree(primary.root)?,
    };
    Ok(Files {
        nodes: walk.nodes,
        label: descriptors.label(),
        variant: variant.to_owned(),
        damaged: walk.damaged,
    })
}

/// How a tree stores its names.
#[derive(Clone, Copy, Debug)]
enum Names {
    /// In an unknown code page, if there is anything but capital letters.
    Plain,
    /// UTF-16.
    Joliet,
    /// In the system use area, `skip` bytes behind its beginning.
    RockRidge { skip: usize },
}

/// Goes through the folders of a tree.
struct Walk<'a> {
    disc: &'a Disc,
    ctx: &'a Ctx,
    lenient: bool,
    block_len: u64,
    names: Names,
    is_xa: bool,
    nodes: Vec<Node>,
    /// Where the folders are that have been read, because hostile images have loops.
    visited: HashSet<u64>,
    folder_bytes: u64,
    /// Size of all continued system use areas.
    area_bytes: Cell<u64>,
    /// How much memory names and targets of links take.
    text_bytes: u64,
    /// Some folders are not where they belong.
    has_moved: bool,
    damaged: bool,
}

/// A folder still to be read.
struct Pending {
    extent: Extent,
    /// Its number in the list, `None` for the root.
    node: Option<usize>,
    depth: usize,
}

impl Walk<'_> {
    /// Give up, or only make a note if as much as possible is to be saved.
    fn damage(&mut self, error: Error) -> Result<()> {
        if !self.lenient {
            return Err(error);
        }
        self.damaged = true;
        Ok(())
    }

    /// Whether the records of the root folder have Rock Ridge data, and how many bytes
    /// of something else precede it in each of them.
    fn find_rock_ridge(&self, root: Extent) -> Result<Option<usize>> {
        let sector = self.disc.data.read_up_to_at(root.at, SECTOR as usize)?;
        let Some(record) = Record::new(&sector) else {
            return Ok(None);
        };
        let read = |at, len| self.continuation(at, len);
        rock_ridge::detect(record.system_use(), &read)
    }

    /// A piece of a system use area that did not fit into its record.
    fn continuation(&self, block: u32, (at, len): (u32, u32)) -> Result<Vec<u8>> {
        let at = u64::from(block) * self.block_len + u64::from(at);
        // It stays within a block. Longer ones cannot be right.
        let len = len.min(SECTOR as u32) as usize;
        // Every record has an area of its own, unless somebody wants to keep us busy.
        self.area_bytes.set(self.area_bytes.get() + len as u64);
        if self.area_bytes.get() > self.disc.data.size() {
            let error = "the attributes of the files do not fit into the image";
            return Err(Error::corrupt(error));
        }
        self.disc.data.read_vec_at(at, len)
    }

    fn tree(mut self, root: Extent) -> Result<Self> {
        let mut pending = vec![Pending {
            extent: root,
            node: None,
            depth: 0,
        }];
        while let Some(folder) = pending.pop() {
            let known = pending.len();
            self.folder(&folder, &mut pending)?;
            // The first folder comes first, as in the list.
            pending[known..].reverse();
        }
        self.remove_shelter();
        Ok(self)
    }

    fn folder(&mut self, folder: &Pending, pending: &mut Vec<Pending>) -> Result<()> {
        let Extent { at, len } = folder.extent;
        if len == 0 {
            // Some programs give all empty folders the same place.
            return Ok(());
        }
        self.folder_bytes = self.folder_bytes.saturating_add(len);
        if !self.visited.insert(at) || folder.depth > MAX_DEPTH {
            return self.damage(Error::corrupt("the folders of the image form a loop"));
        }
        if self.folder_bytes > self.disc.data.size() {
            return self.damage(Error::corrupt("the folders do not fit into the image"));
        }
        let data = self.disc.data.cursor_at(at, len);
        let mut data = BufReader::with_capacity(32 << 10, data);
        let mut sector = Vec::with_capacity(SECTOR as usize);
        let mut done = 0;
        let mut file = Unfinished::default();
        let mut is_empty = true;
        while done < len {
            self.ctx.check_cancelled()?;
            sector.clear();
            let read = (&mut data).take(SECTOR).read_to_end(&mut sector)?;
            if read == 0 {
                self.damage(Error::truncated("a folder lies outside of the image"))?;
                break;
            }
            done += read as u64;
            let mut rest = &sector[..];
            while rest.byte(0) != 0 {
                let Some(record) = Record::new(rest) else {
                    self.damage(Error::corrupt("a record in a folder is damaged"))?;
                    break;
                };
                rest = &rest[record.0.len()..];
                is_empty = false;
                self.record(record, folder, &mut file, pending)?;
            }
        }
        // At least the records for itself and for the one above have to be there. They are
        // missing where a download has left a hole.
        if is_empty && !self.damaged {
            self.damage(Error::corrupt("the list of a folder is missing"))?;
        }
        if !file.pieces.is_empty() {
            self.damage(Error::corrupt("a file lacks its last piece"))?;
        }
        Ok(())
    }

    fn record(
        &mut self,
        record: Record<'_>,
        folder: &Pending,
        file: &mut Unfinished,
        pending: &mut Vec<Pending>,
    ) -> Result<()> {
        if matches!(record.name(), [0 | 1]) || record.has(ASSOCIATED) {
            return Ok(());
        }
        let extent = record.extent(self.block_len);
        if record.has(FOLDER) {
            return self.subfolder(record, extent, folder, pending);
        }
        if !file.pieces.is_empty() && file.name != record.name() {
            self.damage(Error::corrupt("a file lacks its last piece"))?;
            file.pieces.clear();
        }
        file.name = record.name().to_vec();
        file.pieces.push(extent);
        if record.has(CONTINUED) {
            return Ok(());
        }
        let pieces = std::mem::take(&mut file.pieces);

        let Some(attributes) = self.rock_ridge(record)? else {
            return Ok(());
        };
        if let Some(block) = attributes.moved_to {
            return self.moved_folder(record, block, folder, pending);
        }
        let has_other_names = attributes.links > 1;
        let packing = attributes.packing;
        let mut node = self.node(record, attributes, folder, EntryKind::File);
        // The same name again, with another version number.
        let repeats = |other: &Node| other.parent == node.parent && other.name == node.name;
        if self.nodes.last().is_some_and(repeats) {
            node.name = self.name(record.name());
        }
        if node.meta.kind.is_file() && node.target.is_none() {
            self.place(&mut node, record, &pieces, packing);
            let start = pieces.iter().find(|piece| piece.len > 0);
            node.identity = start.filter(|_| has_other_names).map(|piece| piece.at);
        }
        self.push(node)
    }

    fn push(&mut self, node: Node) -> Result<()> {
        // Many records can refer to the same long name.
        self.text_bytes += node.text_len() as u64;
        self.ctx.limits().check_decoder_memory(self.text_bytes)?;
        self.nodes.push(node);
        self.ctx.limits().check_entries(self.nodes.len() as u64)
    }

    /// The Rock Ridge data of a record, empty if there is none. `None` if the record is
    /// to be left out, because the folder is somewhere else in the tree.
    fn rock_ridge(&mut self, record: Record<'_>) -> Result<Option<RockRidge>> {
        let Names::RockRidge { skip } = self.names else {
            return Ok(Some(RockRidge::default()));
        };
        let area = record.system_use().get(skip..).unwrap_or_default();
        let read = |block, range| self.continuation(block, range);
        let (attributes, problem) = RockRidge::read(area, &read);
        if let Some(problem) = problem {
            self.damage(problem)?;
        }
        Ok(Some(attributes).filter(|attributes| !attributes.is_moved))
    }

    fn subfolder(
        &mut self,
        record: Record<'_>,
        extent: Extent,
        folder: &Pending,
        pending: &mut Vec<Pending>,
    ) -> Result<()> {
        let Some(attributes) = self.rock_ridge(record)? else {
            self.has_moved = true;
            return Ok(());
        };
        let node = self.node(record, attributes, folder, EntryKind::Directory);
        self.enter(node, extent, folder, pending)
    }

    /// The standard allows only eight levels of folders. What is deeper has been moved
    /// to the top, and where it belongs there is a file that says where to find it.
    fn moved_folder(
        &mut self,
        record: Record<'_>,
        block: u32,
        folder: &Pending,
        pending: &mut Vec<Pending>,
    ) -> Result<()> {
        let at = u64::from(block) * self.block_len;
        let sector = self.disc.data.read_up_to_at(at, SECTOR as usize)?;
        let Some(itself) = Record::new(&sector) else {
            return self.damage(Error::corrupt("a folder that was moved is missing"));
        };
        let mut attributes = self.rock_ridge(itself)?.unwrap_or_default();
        attributes.name = self.rock_ridge(record)?.and_then(|link| link.name);
        let mut node = self.node(record, attributes, folder, EntryKind::Directory);
        node.meta.modified = node.meta.modified.or(itself.time());
        self.enter(node, itself.extent(self.block_len), folder, pending)
    }

    fn enter(
        &mut self,
        node: Node,
        extent: Extent,
        folder: &Pending,
        pending: &mut Vec<Pending>,
    ) -> Result<()> {
        pending.push(Pending {
            extent,
            node: Some(self.nodes.len()),
            depth: folder.depth + 1,
        });
        self.push(node)
    }

    /// Everything about a file but its data.
    fn node(
        &self,
        record: Record<'_>,
        attributes: RockRidge,
        folder: &Pending,
        kind: EntryKind,
    ) -> Node {
        let name = match attributes.name {
            Some(ref name) => Name::Raw(name.clone()),
            None => without_version(self.name(record.name()), kind.is_file()),
        };
        let mut node = Node::new(folder.node, name, kind);
        node.meta.modified = record.time();
        if record.has(HIDDEN) {
            node.meta.dos_attributes = Some(0x02);
        }
        attributes.apply(&mut node);
        node
    }

    fn name(&self, name: &[u8]) -> Name {
        match self.names {
            Names::Joliet => Name::Text(utf16_be(name)),
            Names::Plain | Names::RockRidge { .. } => Name::Raw(name.to_vec()),
        }
    }

    /// Say where the data of a file is.
    fn place(
        &self,
        node: &mut Node,
        record: Record<'_>,
        extents: &[Extent],
        packing: Option<Packing>,
    ) {
        let stored: u64 = extents.iter().map(|extent| extent.len).sum();
        (node.size, node.method) = (Some(stored), Some("Store"));
        let first = extents.iter().find(|extent| extent.len > 0);
        let Some(&first) = first else {
            return;
        };
        let refused = |what| Content::Unreadable(Error::unsupported_method(what));
        node.content = match packing {
            _ if record.is_interleaved() => refused("interleaved files are not supported"),
            Some(Packing::Sparse) => refused("sparse files of Rock Ridge are not supported"),
            Some(Packing::Zisofs { size }) => {
                (node.size, node.method) = (Some(size), Some("zisofs"));
                node.packed_size = Some(stored);
                self.unpacked(extents, first.at, size)
            }
            None => match (self.larger_sectors(record, first, stored), extents) {
                (Some((content, size)), _) => {
                    node.size = Some(size);
                    content
                }
                (None, &[Extent { at, len }]) => Content::Piece { at, len },
                (None, _) => match self.joined(extents) {
                    Ok(pieces) => Content::Pieces(pieces),
                    Err(e) => Content::Unreadable(e),
                },
            },
        };
    }

    fn joined(&self, extents: &[Extent]) -> Result<Extents> {
        let pieces = extents
            .iter()
            .map(|&Extent { at, len }| Piece::Data { at, len });
        Extents::new(Arc::clone(&self.disc.data), pieces)
    }

    fn unpacked(&self, extents: &[Extent], at: u64, size: u64) -> Content {
        match self.joined(extents) {
            Ok(packed) => Content::made(at, move || {
                let packed: SharedSource = Arc::new(packed.clone());
                zisofs::unpacked(packed, size)
            }),
            Err(e) => Content::Unreadable(e),
        }
    }

    /// Video CDs have files whose sectors have more than 2048 bytes. Their records tell
    /// a size as if they were ordinary ones, so the result has the true one as well.
    fn larger_sectors(
        &self,
        record: Record<'_>,
        first: Extent,
        stored: u64,
    ) -> Option<(Content, u64)> {
        const FORM_2: u16 = 0x1000;
        const MIXED: u16 = 0x2000;
        let area = record.system_use();
        let is_marked = self.is_xa && area.part(6, 2) == b"XA";
        let attributes = if is_marked { area.u16_be(4) } else { 0 };
        let sector = first.at / SECTOR;
        let part = match self.disc.kind(sector) {
            Sectors::Plain if attributes & (FORM_2 | MIXED) != 0 => {
                let error = "the image has only a part of each sector of this file";
                return Some((Content::Unreadable(Error::corrupt(error)), stored));
            }
            Sectors::Form2 if attributes & MIXED == 0 => Part::Form2,
            Sectors::Form1 | Sectors::Form2 if attributes & MIXED != 0 => Part::Whole,
            _ => return None,
        };
        let size = stored.div_ceil(SECTOR) * part.len();
        let piece = Piece::Data {
            at: sector * part.len(),
            len: size,
        };
        let content = match Extents::new(self.disc.view(part), [piece]) {
            Ok(pieces) => Content::made(first.at, move || Ok(Arc::new(pieces.clone()))),
            Err(e) => Content::Unreadable(e),
        };
        Some((content, size))
    }

    /// Folders that had to be moved were collected in one at the top, which is empty
    /// now that they are where they belong.
    fn remove_shelter(&mut self) {
        let is_shelter = |node: &Node| {
            let name = match &node.name {
                Name::Raw(name) => &name[..],
                Name::Text(name) => name.as_bytes(),
            };
            let names = [&b"rr_moved"[..], b".rr_moved"];
            node.parent.is_none() && node.meta.kind.is_dir() && names.contains(&name)
        };
        let shelter = self.nodes.iter().position(is_shelter);
        if let Some(shelter) = shelter
            && self.has_moved
            && !self.nodes.iter().any(|node| node.parent == Some(shelter))
        {
            self.nodes.remove(shelter);
            for node in &mut self.nodes {
                node.parent = node
                    .parent
                    .map(|parent| parent - usize::from(parent > shelter));
            }
        }
    }
}

/// A file of which there are more pieces in the next records.
#[derive(Default)]
struct Unfinished {
    name: Vec<u8>,
    pieces: Vec<Extent>,
}

/// Remove what only the standard wants to have in a name: `README.;1` is `README`.
fn without_version(name: Name, is_file: bool) -> Name {
    fn stem(name: &[u8]) -> usize {
        let Some(semicolon) = name.iter().rposition(|&b| b == b';') else {
            return name.len();
        };
        let version = &name[semicolon + 1..];
        let is_version = (1..=5).contains(&version.len()) && version.iter().all(u8::is_ascii_digit);
        if is_version { semicolon } else { name.len() }
    }
    match name {
        Name::Raw(mut name) if is_file => {
            name.truncate(stem(&name));
            if name.len() > 1 && name.ends_with(b".") {
                name.pop();
            }
            Name::Raw(name)
        }
        Name::Text(mut name) if is_file => {
            name.truncate(stem(name.as_bytes()));
            Name::Text(name)
        }
        name => name,
    }
}
