//! The blocks and B-trees of APFS.
//!
//! ```text
//! block  0 u64 checksum   8 u64 number of the object   16 u64 transaction
//!       24 u32 kind in the lower half, and how the object is stored:
//!          40000000 its number is that of the block, 80000000 only in memory,
//!          neither: an object map tells the block   28 u32 kind of the content
//! node  32 u16 flags   34 u16 level, 0 for leaves   36 u32 number of entries
//!       40 u16 position (behind 56) and u16 length of the table
//!       56 the table, the keys, free space, the values from the end backwards
//! table entry   u16 key, u16 key length, u16 value, u16 value length
//!               or only u16 key, u16 value if all of them have the same length
//! ```
//!
//! Keys are found relative to the end of the table, values relative to the end of the
//! block or, in the root node, of what precedes its last 40 bytes. These describe the
//! tree, with the length of keys and values if they are all the same.

use std::collections::{HashMap, HashSet};

use babydeer_core::{
    Ctx, Error, Result,
    source::{SharedSource, SourceExt},
};

use crate::fields::Fields;

pub(super) const SUPERBLOCK: u32 = 1;
const OBJECT_MAP: u32 = 0xb;
pub(super) const VOLUME: u32 = 0xd;
const PHYSICAL: u32 = 0x4000_0000;

const IS_ROOT: u16 = 1;
const HAS_FIXED_ENTRIES: u16 = 4;
const HAS_NO_HEADER: u16 = 0x10;
const NODE_HEADER_LEN: usize = 56;
const TREE_INFO_LEN: usize = 40;
const MAX_LEVELS: u16 = 16;

/// Reads blocks and verifies their checksums.
#[derive(Clone)]
pub(super) struct Blocks {
    pub image: SharedSource,
    pub len: usize,
}

impl Blocks {
    /// `None` if the block is damaged.
    fn read_checked(&self, number: u64) -> Result<Option<Vec<u8>>> {
        let block = self.read_any(number)?;
        Ok((checksum(&block) == block.u64_le(0)).then_some(block))
    }

    fn read_any(&self, number: u64) -> Result<Vec<u8>> {
        let at = number.checked_mul(self.len as u64);
        let at = at.ok_or_else(|| Error::corrupt("a block lies outside of the image"))?;
        self.image.read_vec_at(at, self.len)
    }

    /// The object in this block.
    pub fn object(&self, number: u64, kind: u32) -> Result<Vec<u8>> {
        let block = self.read_checked(number)?.ok_or_else(wrong_checksum)?;
        if block.u32_le(24) & 0xffff != kind {
            return Err(Error::corrupt(
                "a block of the file system has the wrong kind",
            ));
        }
        Ok(block)
    }

    /// The same for one that may be damaged or something else.
    pub fn try_object(&self, number: u64, kind: u32) -> Option<Vec<u8>> {
        self.object(number, kind).ok()
    }
}

fn wrong_checksum() -> Error {
    Error::checksum("a block of the file system is damaged")
}

/// The variant of Fletcher's checksum with 64 bits that APFS uses.
fn checksum(block: &[u8]) -> u64 {
    const M: u64 = 0xffff_ffff;
    let (mut a, mut b) = (0u64, 0u64);
    // The sums cannot overflow within so many words.
    for words in block.get(8..).unwrap_or_default().chunks(4 << 10) {
        for word in words.as_chunks::<4>().0 {
            a += u64::from(u32::from_le_bytes(*word));
            b += a;
        }
        a %= M;
        b %= M;
    }
    let low = M - (a + b) % M;
    let high = M - (a + low) % M;
    high << 32 | low
}

/// Tells where objects are that move when they change.
#[derive(Default)]
pub(super) struct ObjectMap(HashMap<u64, u64>);

impl ObjectMap {
    pub fn find(&self, object: u64) -> Result<u64> {
        let block = self.0.get(&object).copied();
        block.ok_or_else(|| Error::corrupt("a part of the file system is missing"))
    }

    /// Read the map in block `number`, as of the given transaction.
    pub fn read(blocks: &Blocks, number: u64, transaction: u64, ctx: &Ctx) -> Result<Self> {
        const IS_DELETED: u32 = 1;
        let map = blocks.object(number, OBJECT_MAP)?;
        let mut newest: HashMap<u64, (u64, u64, bool)> = HashMap::new();
        let tree = Tree {
            blocks,
            map: None,
            root: map.u64_le(48),
            is_physical: true,
            lenient: false,
        };
        tree.walk(ctx, &mut |key, value| {
            let (object, changed) = (key.u64_le(0), key.u64_le(8));
            if changed > transaction {
                return Ok(());
            }
            let block = value.u64_le(8);
            let is_deleted = value.u32_le(0) & IS_DELETED != 0;
            let entry = newest.entry(object).or_insert((changed, block, is_deleted));
            if entry.0 <= changed {
                *entry = (changed, block, is_deleted);
            }
            ctx.limits().check_entries(newest.len() as u64 / 4)
        })?;
        let existing = newest
            .into_iter()
            .filter(|(_, (_, _, is_deleted))| !is_deleted);
        Ok(ObjectMap(
            existing
                .map(|(object, (_, block, _))| (object, block))
                .collect(),
        ))
    }
}

/// Whether the kind of an object says that its number is that of its block.
pub(super) fn is_physical(kind: u32) -> bool {
    kind & 0xc000_0000 == PHYSICAL
}

pub(super) struct Tree<'a> {
    pub blocks: &'a Blocks,
    /// For trees whose nodes move.
    pub map: Option<&'a ObjectMap>,
    pub root: u64,
    pub is_physical: bool,
    /// Leave out damaged parts.
    pub lenient: bool,
}

/// Lengths of keys and values, from the root node.
#[derive(Clone, Copy, Default)]
struct Fixed {
    key: usize,
    value: usize,
}

/// Gets the key and the value of a record.
type Visit<'a> = &'a mut dyn FnMut(&[u8], &[u8]) -> Result<()>;

impl Tree<'_> {
    /// Call `visit` with the key and value of all records, in their order. Returns whether
    /// something was left out.
    pub fn walk(&self, ctx: &Ctx, visit: Visit<'_>) -> Result<bool> {
        let mut damaged = false;
        let mut visited = HashSet::new();
        let mut fixed = None;
        // Nodes still to be read, with the level they have to be on.
        let mut pending = vec![(self.root, None)];
        while let Some((object, level)) = pending.pop() {
            ctx.check_cancelled()?;
            let known = pending.len();
            let result = self.node(object, level, &mut fixed, &mut visited, &mut pending, visit);
            pending[known..].reverse();
            match result {
                Err(error) if !self.lenient || error.is_fatal() => return Err(error),
                Err(_) => damaged = true,
                Ok(()) => {}
            }
        }
        Ok(damaged)
    }

    fn node(
        &self,
        object: u64,
        level: Option<u16>,
        fixed: &mut Option<Fixed>,
        visited: &mut HashSet<u64>,
        pending: &mut Vec<(u64, Option<u16>)>,
        visit: Visit<'_>,
    ) -> Result<()> {
        let broken = || Error::corrupt("a table of the file system is damaged");
        let number = match self.map {
            Some(map) if !self.is_physical => map.find(object)?,
            _ => object,
        };
        if !visited.insert(number) {
            return Err(broken());
        }
        let block = self.blocks.read_any(number)?;
        let flags = block.u16_le(32);
        // Nodes without a header are protected by the seal of the volume instead.
        if flags & HAS_NO_HEADER == 0 && checksum(&block) != block.u64_le(0) {
            return Err(wrong_checksum());
        }
        let found = block.u16_le(34);
        if level.is_some_and(|level| level != found) || found >= MAX_LEVELS {
            return Err(broken());
        }
        let mut values_end = block.len();
        if flags & IS_ROOT != 0 {
            values_end -= TREE_INFO_LEN;
            let info = &block[values_end..];
            *fixed = Some(Fixed {
                key: info.u32_le(8) as usize,
                value: info.u32_le(12) as usize,
            });
        }
        let fixed = fixed.unwrap_or_default();
        let table = NODE_HEADER_LEN + usize::from(block.u16_le(40));
        let keys = table + usize::from(block.u16_le(42));
        let has_fixed = flags & HAS_FIXED_ENTRIES != 0;
        let entry_len = if has_fixed { 4 } else { 8 };
        let count = block.u32_le(36) as usize;
        if count > block.len() / entry_len {
            return Err(broken());
        }
        for index in 0..count {
            let entry = block.part(table + index * entry_len, entry_len);
            if entry.len() < entry_len {
                return Err(broken());
            }
            let (key, key_len, value, value_len) = match has_fixed {
                true => (entry.u16_le(0), fixed.key, entry.u16_le(2), fixed.value),
                false => (
                    entry.u16_le(0),
                    entry.u16_le(2).into(),
                    entry.u16_le(4),
                    entry.u16_le(6).into(),
                ),
            };
            const NO_VALUE: u16 = 0xffff;
            let key = block.part(keys + usize::from(key), key_len);
            let value = match value {
                NO_VALUE => &[],
                back => {
                    let at = values_end.checked_sub(back.into()).ok_or_else(broken)?;
                    // Keys of the tables above can be followed by a hash.
                    let len = if found > 0 { 8 } else { value_len };
                    let value = block.part(at, len);
                    if value.len() < len {
                        return Err(broken());
                    }
                    value
                }
            };
            if key.len() < key_len {
                return Err(broken());
            }
            match found.checked_sub(1) {
                Some(below) => pending.push((value.u64_le(0), Some(below))),
                None => visit(key, value)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_checksum() {
        let block: Vec<u8> = (0..4096).map(|i| i as u8).collect();
        assert_eq!(checksum(&block), 0x7a77_9479_8d92_7784);
    }
}
