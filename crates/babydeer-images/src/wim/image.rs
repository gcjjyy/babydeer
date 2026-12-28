//! The folders and files of an image.

use std::collections::{HashMap, HashSet};

use babydeer_core::{Ctx, EntryKind, Error, Result, time::from_filetime};

use super::table::Hash;
use crate::{
    fields::Fields,
    volume::{Name, Node},
};

const RECORD_LEN: usize = 102;
const STREAM_LEN: usize = 38;
const MAX_DEPTH: usize = 256;

const DIRECTORY: u32 = 0x10;
const REPARSE_POINT: u32 = 0x400;
const ENCRYPTED: u32 = 0x4000;
/// The attributes that mean the same in all formats.
const USUAL: u32 = 0xffff;

/// The kinds of links.
const SYMBOLIC_LINK: u32 = 0xa000_000c;
const JUNCTION: u32 = 0xa000_0003;

const NO_HASH: Hash = [0; 20];

/// What a file consists of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Data {
    /// Folders, empty files and further names of others.
    Nothing,
    Content(Hash),
    /// The target of a symbolic link or, if it is `false`, a junction.
    Target(Hash, bool),
    Encrypted,
    /// Windows can only read this file together with something else.
    Special,
}

/// All files of the images, in the same order.
#[derive(Default)]
pub(super) struct Files {
    pub nodes: Vec<Node>,
    pub data: Vec<Data>,
    /// How many streams were left out.
    pub streams: usize,
    pub damaged: bool,
    identities: u64,
}

fn aligned(at: usize) -> usize {
    at.saturating_add(7) & !7
}

fn text(units: &[u8]) -> String {
    let units = units.as_chunks::<2>().0.iter();
    let units: Vec<u16> = units.map(|unit| u16::from_le_bytes(*unit)).collect();
    String::from_utf16_lossy(&units)
}

/// A record of the list, and where the next one begins.
struct Record<'a> {
    data: &'a [u8],
    attributes: u32,
    name: String,
    hash: Hash,
    streams: Vec<Hash>,
    named_streams: usize,
    next: usize,
}

impl<'a> Record<'a> {
    /// `None` at the end of a folder.
    fn read(list: &'a [u8], at: usize) -> Result<Option<Self>> {
        let damaged = || Error::corrupt("the list of files in the image is damaged");
        let rest = list.get(at..).ok_or_else(damaged)?;
        let len = rest.first_chunk().map(|len| u64::from_le_bytes(*len));
        let len = usize::try_from(len.ok_or_else(damaged)?).map_err(|_| damaged())?;
        if len <= 8 {
            return Ok(None);
        }
        let data = rest.get(..len).filter(|data| data.len() >= RECORD_LEN);
        let data = data.ok_or_else(damaged)?;
        let name_len = usize::from(data.u16_le(100));
        let name = data.get(RECORD_LEN..RECORD_LEN + name_len);
        let mut record = Record {
            data,
            attributes: data.u32_le(8),
            name: text(name.ok_or_else(damaged)?),
            hash: data.array(64),
            streams: Vec::new(),
            named_streams: 0,
            next: aligned(at + len),
        };
        for _ in 0..data.u16_le(96) {
            let rest = list.get(record.next..).ok_or_else(damaged)?;
            let len = usize::try_from(rest.u64_le(0)).map_err(|_| damaged())?;
            if len < STREAM_LEN || len > rest.len() {
                return Err(damaged());
            }
            match rest.u16_le(36) {
                0 => record.streams.push(rest.array(16)),
                _ => record.named_streams += 1,
            }
            record.next = aligned(record.next + len);
        }
        Ok(Some(record))
    }

    /// Where the records of the folder begin.
    fn children(&self) -> u64 {
        self.data.u64_le(16)
    }

    fn data(&self) -> Data {
        let mut hashes = Vec::with_capacity(1 + self.streams.len());
        if self.hash != NO_HASH || self.streams.is_empty() {
            hashes.push(self.hash);
        }
        hashes.extend(&self.streams);
        let mut hashes = hashes.into_iter();
        if self.attributes & ENCRYPTED != 0 && self.attributes & DIRECTORY == 0 {
            return Data::Encrypted;
        }
        if self.attributes & REPARSE_POINT != 0 {
            let target = hashes.next().unwrap_or(NO_HASH);
            match self.data.u32_le(88) {
                SYMBOLIC_LINK => return Data::Target(target, true),
                JUNCTION => return Data::Target(target, false),
                _ => {}
            }
        }
        let content = hashes.next().filter(|hash| *hash != NO_HASH);
        match content {
            _ if self.attributes & DIRECTORY != 0 => Data::Nothing,
            Some(hash) => Data::Content(hash),
            None if self.attributes & REPARSE_POINT != 0 => Data::Special,
            None => Data::Nothing,
        }
    }

    fn node(&self, parent: Option<usize>, data: Data) -> Node {
        let kind = match data {
            Data::Special => EntryKind::Special,
            Data::Nothing if self.attributes & DIRECTORY != 0 => EntryKind::Directory,
            _ => EntryKind::File,
        };
        // A slash in a name would look like a folder.
        let name = self.name.replace(['/', '\\'], "_");
        let mut node = Node::new(parent, Name::Text(name), kind);
        node.meta.dos_attributes = Some(self.attributes & USUAL & !(REPARSE_POINT | ENCRYPTED));
        node.meta.created = from_filetime(self.data.u64_le(40));
        node.meta.accessed = from_filetime(self.data.u64_le(48));
        node.meta.modified = from_filetime(self.data.u64_le(56));
        if let Some([uid, gid, mode]) = self.unix() {
            node.meta.uid = Some(uid);
            node.meta.gid = Some(gid);
            node.meta.unix_mode = Some(mode & 0o7777);
        }
        node
    }

    /// What wimlib writes about files of Unix: owner, group and mode.
    fn unix(&self) -> Option<[u32; 3]> {
        const UNIX_DATA: u32 = 0x337d_d873;
        let name_len = |at: usize| match usize::from(self.data.u16_le(at)) {
            0 => 0,
            // With the zero at the end.
            len => len + 2,
        };
        let mut at = aligned(RECORD_LEN + name_len(100) + name_len(98));
        while let Some(item) = self.data.get(at..).filter(|item| item.len() >= 8) {
            let len = item.u32_le(4) as usize;
            if item.u32_le(0) == UNIX_DATA && len >= 12 {
                return Some([8, 12, 16].map(|at| item.u32_le(at)));
            }
            at = aligned(at.saturating_add(8).saturating_add(len));
        }
        None
    }

    /// The number that all names of this file share.
    fn link_group(&self) -> Option<u64> {
        let is_other = self.attributes & (REPARSE_POINT | DIRECTORY) != 0;
        Some(self.data.u64_le(88)).filter(|group| *group != 0 && !is_other)
    }
}

impl Files {
    /// Add the files of an image, whose `list` is given, in the folder with the name `folder`.
    pub fn add(
        &mut self,
        list: &[u8],
        folder: Option<String>,
        lenient: bool,
        ctx: &Ctx,
    ) -> Result<()> {
        let base = folder.map(|name| {
            self.nodes
                .push(Node::new(None, Name::Text(name), EntryKind::Directory));
            self.data.push(Data::Nothing);
            self.nodes.len() - 1
        });
        let permissions = list.first_chunk().map_or(0, |len| u32::from_le_bytes(*len));
        let root = Record::read(list, aligned(permissions.max(8) as usize))?;
        let root = root.ok_or_else(|| Error::corrupt("the image has no root folder"))?;
        self.streams += root.named_streams;
        let mut identities: HashMap<u64, u64> = HashMap::new();
        let mut visited = HashSet::new();
        // Folders that have still to be read: node, place of the list, depth.
        let mut pending = vec![(base, root.children(), 0)];
        while let Some((parent, at, depth)) = pending.pop() {
            if at == 0 {
                continue;
            }
            let first = pending.len();
            let start = at;
            let mut at = usize::try_from(at).unwrap_or(usize::MAX);
            let mut is_first = true;
            loop {
                let record = match Record::read(list, at) {
                    Ok(Some(record)) => record,
                    // Empty folders may have this end in common.
                    Ok(None) => break,
                    Err(e) => {
                        self.damage(lenient, e.message())?;
                        break;
                    }
                };
                if is_first && (depth >= MAX_DEPTH || !visited.insert(start)) {
                    self.damage(lenient, "the folders of the image form a loop")?;
                    break;
                }
                is_first = false;
                at = record.next;
                let data = record.data();
                let mut node = record.node(parent, data);
                self.streams += record.named_streams;
                if let Some(group) = record.link_group() {
                    self.identities += 1;
                    let next = self.identities;
                    node.identity = Some(*identities.entry(group).or_insert(next));
                }
                if node.meta.kind == EntryKind::Directory {
                    pending.push((Some(self.nodes.len()), record.children(), depth + 1));
                }
                self.nodes.push(node);
                self.data.push(data);
                if self.nodes.len().is_multiple_of(1024) {
                    ctx.check_cancelled()?;
                    ctx.limits().check_entries(self.nodes.len() as u64)?;
                }
            }
            // The first folder has to be the next one.
            pending[first..].reverse();
        }
        Ok(())
    }

    fn damage(&mut self, lenient: bool, message: &str) -> Result<()> {
        self.damaged = true;
        match lenient {
            true => Ok(()),
            false => Err(Error::corrupt(message.to_owned())),
        }
    }
}

/// Where a link leads to. `data` is what Windows stores for it.
pub(super) fn target(data: &[u8], is_symbolic: bool) -> Option<String> {
    let start = if is_symbolic { 12 } else { 8 };
    let name = |at: usize| {
        let from = start + usize::from(data.u16_le(at));
        let name = data.get(from..from + usize::from(data.u16_le(at + 2)))?;
        Some(text(name)).filter(|name| !name.is_empty())
    };
    // The name for people comes second, but may be missing. The first one can have the
    // prefix by which Windows knows that a path is complete.
    let found = name(4).or_else(|| name(0))?;
    let found = found.strip_prefix("\\??\\").unwrap_or(&found);
    Some(found.replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    const HASH: Hash = [7; 20];
    const OTHER: Hash = [8; 20];

    /// A record with the number at 88, and streams with their names.
    fn record(
        name: &str,
        attributes: u32,
        children: u64,
        hash: Hash,
        number: u64,
        streams: &[(&str, Hash)],
    ) -> Vec<u8> {
        let utf16 = |text: &str| {
            text.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let pad = |data: &mut Vec<u8>| data.resize(data.len().next_multiple_of(8), 0);
        let name = utf16(name);
        let mut data = vec![0; RECORD_LEN];
        data[8..12].copy_from_slice(&attributes.to_le_bytes());
        data[16..24].copy_from_slice(&children.to_le_bytes());
        data[64..84].copy_from_slice(&hash);
        data[88..96].copy_from_slice(&number.to_le_bytes());
        data[96] = streams.len() as u8;
        data[100] = name.len() as u8;
        data.extend(name);
        data.extend([0, 0]);
        pad(&mut data);
        let len = data.len() as u64;
        data[..8].copy_from_slice(&len.to_le_bytes());
        for (name, hash) in streams {
            let name = utf16(name);
            data.extend((STREAM_LEN as u64 + name.len() as u64 + 2).to_le_bytes());
            data.extend([0; 8]);
            data.extend(hash);
            data.extend((name.len() as u16).to_le_bytes());
            data.extend(name);
            data.extend([0, 0]);
            pad(&mut data);
        }
        data
    }

    fn list(root_children: u64, records: &[Vec<u8>]) -> Vec<u8> {
        let mut list = vec![8, 0, 0, 0, 0, 0, 0, 0];
        list.extend(record("", DIRECTORY, root_children, NO_HASH, 0, &[]));
        list.extend([0; 8]);
        list.extend(records.concat());
        list.extend([0; 8]);
        list
    }

    /// Where the records behind the root begin.
    const FIRST: u64 = 8 + 104 + 8;

    #[test]
    fn everything_that_files_can_be() {
        let link = u64::from(SYMBOLIC_LINK);
        let records = [
            record("plain", 0x20, 0, HASH, 0, &[]),
            record("empty", 0x20, 0, NO_HASH, 0, &[]),
            record(
                "streams",
                0x20,
                0,
                NO_HASH,
                0,
                &[("", HASH), ("Zone", OTHER)],
            ),
            record("first/name", 0x20, 0, HASH, 5, &[]),
            record("second name", 0x20, 0, HASH, 5, &[]),
            record("link", REPARSE_POINT, 0, HASH, link, &[]),
            record(
                "junction",
                REPARSE_POINT | DIRECTORY,
                0,
                NO_HASH,
                JUNCTION.into(),
                &[("", HASH)],
            ),
            record("secret", ENCRYPTED, 0, HASH, 0, &[]),
            record("cloud", REPARSE_POINT, 0, HASH, 0x9000_001a, &[]),
            record(
                "compact",
                REPARSE_POINT,
                0,
                HASH,
                0x8000_0017,
                &[("", OTHER)],
            ),
        ];
        let mut files = Files::default();
        let list = list(FIRST, &records);
        files
            .add(&list, Some("1".to_owned()), false, &Ctx::default())
            .unwrap();
        let expected = [
            Data::Nothing,
            Data::Content(HASH),
            Data::Nothing,
            Data::Content(HASH),
            Data::Content(HASH),
            Data::Content(HASH),
            Data::Target(HASH, true),
            Data::Target(HASH, false),
            Data::Encrypted,
            Data::Special,
            Data::Content(OTHER),
        ];
        assert_eq!(files.data, expected);
        assert_eq!(files.streams, 1);
        assert_eq!(files.nodes[4].name, Name::Text("first_name".to_owned()));
        assert!(files.nodes[4].identity.is_some());
        assert_eq!(files.nodes[4].identity, files.nodes[5].identity);
        assert_eq!(files.nodes[9].meta.kind, EntryKind::Special);
        assert!(files.nodes[1..].iter().all(|node| node.parent == Some(0)));
    }

    #[test]
    fn loops_and_gaps() {
        let ctx = Ctx::default();
        // This folder contains itself.
        let records = [record("a", DIRECTORY, FIRST, NO_HASH, 0, &[])];
        for list in [list(FIRST, &records), list(1 << 40, &records)] {
            let error = Files::default().add(&list, None, false, &ctx).unwrap_err();
            assert_eq!(error.code(), ErrorCode::Corrupt);
            let mut files = Files::default();
            files.add(&list, None, true, &ctx).unwrap();
            assert!(files.damaged && files.nodes.len() < 2);
        }
    }

    #[test]
    fn targets_of_links() {
        let names = |first: &str, second: &str| {
            let utf16 = |text: &str| {
                text.encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>()
            };
            let (first, second) = (utf16(first), utf16(second));
            let places = [0, first.len(), first.len(), second.len()];
            let mut data: Vec<u8> = places
                .iter()
                .flat_map(|n| (*n as u16).to_le_bytes())
                .collect();
            data.extend(first);
            data.extend(second);
            data
        };
        let junction = names("\\??\\C:\\Users", "C:\\Users");
        assert_eq!(target(&junction, false).unwrap(), "C:/Users");
        assert_eq!(
            target(&names("\\??\\C:\\Users", ""), false).unwrap(),
            "C:/Users"
        );
        let mut link = names("..\\a", "..\\a");
        link.splice(8..8, [1, 0, 0, 0]);
        assert_eq!(target(&link, true).unwrap(), "../a");
        assert_eq!(target(&link[..14], true), None);
        assert_eq!(target(&[], true), None);
    }
}
