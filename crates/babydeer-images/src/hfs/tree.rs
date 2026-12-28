//! The B-trees in which HFS and HFS+ keep names, attributes and fragments of files.
//!
//! A tree is a file of nodes of equal length. Node 0 describes the tree. The leaves
//! hold all records and are linked, so the index above them is not needed for reading
//! everything.
//!
//! ```text
//! node:    0 u32 next node   4 u32 previous   8 i8 kind (-1 leaf, 0 index, 1 header, 2 map)
//!          10 u16 number of records
//!          at the end, backwards: u16 position of each record, then of the free space
//! header: 16 u32 root   20 u32 number of records   24 u32 first leaf   32 u16 node length
//! record:  key length (u16 with HFS+, u8 with HFS), key, data at the next even position
//! ```

use std::collections::HashSet;

use babydeer_core::{
    Ctx, Error, Result,
    source::{SharedSource, SourceExt},
};

use crate::fields::Fields;

const LEAF: u8 = 0xff;

/// How much of a table is searched for remains. No real one is longer, but a disk can
/// pretend to have far more zeros than anybody could read.
const MAX_SALVAGED: u64 = 4 << 30;

pub(super) struct Tree {
    file: SharedSource,
    /// Whether the length of keys takes two bytes.
    wide_keys: bool,
    node_len: usize,
    nodes: u32,
    first_leaf: u32,
}

pub(super) struct Record<'a> {
    pub key: &'a [u8],
    pub data: &'a [u8],
}

impl Tree {
    pub fn open(file: SharedSource, wide_keys: bool) -> Result<Self> {
        let header = file.read_up_to_at(0, 64)?;
        let mut tree = Tree {
            file,
            wide_keys,
            node_len: 512,
            nodes: 0,
            first_leaf: 0,
        };
        // A volume without fragmented files need not have a tree for them.
        if header.is_empty() {
            return Ok(tree);
        }
        let node_len = usize::from(header.u16_be(32));
        if header.byte(8) != 1 || !node_len.is_power_of_two() || node_len < 512 {
            return Err(Error::corrupt("a table of the file system is damaged"));
        }
        tree.first_leaf = header.u32_be(24);
        tree.node_len = node_len;
        tree.nodes = u32::try_from(tree.file.size() / node_len as u64).unwrap_or(u32::MAX);
        Ok(tree)
    }

    /// Call `visit` with all records, in the order of their keys.
    pub fn walk(&self, ctx: &Ctx, visit: &mut dyn FnMut(Record) -> Result<()>) -> Result<()> {
        let mut node = vec![0; self.node_len];
        let mut number = self.first_leaf;
        let mut visited = HashSet::new();
        while number != 0 {
            ctx.check_cancelled()?;
            if number >= self.nodes || !visited.insert(number) {
                return Err(Error::corrupt(
                    "the links in a table of the file system are wrong",
                ));
            }
            let at = u64::from(number) * self.node_len as u64;
            self.file.read_exact_at(at, &mut node)?;
            if node[8] != LEAF {
                return Err(damaged_node());
            }
            for record in self.records(&node) {
                visit(record?)?;
            }
            number = node.u32_be(0);
        }
        Ok(())
    }

    /// Like [`walk`](Self::walk), but without relying on the links and ignoring what is
    /// damaged. The records come in no particular order.
    pub fn salvage(&self, ctx: &Ctx, visit: &mut dyn FnMut(Record) -> Result<()>) -> Result<()> {
        let mut node = vec![0; self.node_len];
        let most = (MAX_SALVAGED / self.node_len as u64) as u32;
        for number in 1..self.nodes.min(most) {
            ctx.check_cancelled()?;
            let at = u64::from(number) * self.node_len as u64;
            if self.file.read_exact_at(at, &mut node).is_err() || node[8] != LEAF {
                continue;
            }
            for record in self.records(&node).flatten() {
                // Problems with single records are not fatal here, unlike limits.
                match visit(record) {
                    Err(e) if e.is_fatal() => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn records<'a>(&'a self, node: &'a [u8]) -> impl Iterator<Item = Result<Record<'a>>> + 'a {
        let count = usize::from(node.u16_be(10));
        let position = move |index: usize| {
            let at = node.len().checked_sub(2 * (index + 1))?;
            Some(usize::from(node.u16_be(at)))
        };
        (0..count).map(move |index| {
            let record = || {
                let start = position(index)?;
                let record = node.get(start..position(index + 1)?)?;
                let (key_at, key_len) = if self.wide_keys {
                    (
                        2,
                        usize::from(record.first_chunk().map(|b| u16::from_be_bytes(*b))?),
                    )
                } else {
                    (1, usize::from(*record.first()?))
                };
                let key = record.get(key_at..key_at + key_len)?;
                let data_at = (key_at + key_len).next_multiple_of(2);
                Some(Record {
                    key,
                    data: record.get(data_at..)?,
                })
            };
            record().ok_or_else(damaged_node)
        })
    }
}

fn damaged_node() -> Error {
    Error::corrupt("a part of a table of the file system is damaged")
}
