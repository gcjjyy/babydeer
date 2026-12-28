//! Rock Ridge, which keeps what Unix knows about a file.
//!
//! Records of folders have room for a *system use area* behind the name. The System Use
//! Sharing Protocol (IEEE P1281) divides it into fields that have a signature of two
//! letters, a length and a version; the Rock Ridge Interchange Protocol (IEEE P1282)
//! defines what most of them mean. If there is not enough room, the last field `CE`
//! says where to go on. Numbers are stored in both byte orders, as in ISO 9660.
//!
//! | Field | |
//! |---|---|
//! | `SP` | only in the record of the root folder itself: 4: `BE EF`, 6 u8: how many bytes to skip at the beginning of every area |
//! | `CE` | 4 both u32: block, 12: offset in it, 20: length of the area that comes next |
//! | `ST` | the end |
//! | `ER` | names the extension in use, here `RRIP_1991A` or `IEEE_P1282` |
//! | `PX` | 4 both u32: mode, 12: number of names, 20: owner, 28: group |
//! | `NM` | 4 u8: flags, 5: name. Flag 1 says that it goes on in the next `NM` |
//! | `SL` | 4 u8: flags, 5: components of the target of a link. Each has flags (1 goes on in the next component, 2 `.`, 4 `..`, 8 `/`), a length and a text |
//! | `TF` | 4 u8: which times there are, beginning with the lowest bit: creation, change, access, and four others. With 0x80 they are in the long form |
//! | `CL` | 4 both u32: block of the folder that belongs here. It had to be moved because only eight levels of folders are allowed |
//! | `RE` | marks this folder in the place to which it was moved |
//! | `ZF` | the file is compressed, see [`zisofs`](super::zisofs) |
//! | `SF` | the file is sparse |

use babydeer_core::{EntryKind, Error, Result, time::Timestamp};

use super::{both_u32, long_time, short_time};
use crate::{
    fields::Fields,
    volume::{Name, Node},
};

/// How the file system is called if it has these attributes.
pub(crate) const NAME: &str = "ISO 9660, Rock Ridge";

/// Longer chains of areas are only made to do harm.
const MAX_AREAS: usize = 32;

/// Reads the area at a block that begins at an offset and has a length.
type ReadArea<'a> = dyn Fn(u32, (u32, u32)) -> Result<Vec<u8>> + 'a;

/// How the data of a file is stored, if not as it is.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Packing {
    Zisofs {
        /// Size of the unpacked file.
        size: u64,
    },
    Sparse,
}

/// The Rock Ridge data of a record.
#[derive(Debug, Default)]
pub(crate) struct RockRidge {
    pub name: Option<Vec<u8>>,
    mode: Option<u32>,
    /// How many names the file has.
    pub links: u32,
    owner: u32,
    group: u32,
    target: Option<Vec<u8>>,
    modified: Option<Timestamp>,
    accessed: Option<Timestamp>,
    created: Option<Timestamp>,
    pub moved_to: Option<u32>,
    pub is_moved: bool,
    pub packing: Option<Packing>,
}

impl RockRidge {
    /// Everything that can be read, and what was wrong with the rest.
    pub fn read(area: &[u8], read: &ReadArea<'_>) -> (Self, Option<Error>) {
        let mut found = RockRidge::default();
        let mut target = Target::default();
        let result = each_field(area, read, |field| match field.part(0, 2) {
            // Flags 2 and 4 stand for the folder itself and the one above.
            b"NM" if field.byte(4) & 6 == 0 => {
                let name = found.name.get_or_insert_default();
                name.extend_from_slice(field.get(5..).unwrap_or_default());
            }
            b"PX" if field.len() >= 36 => {
                found.mode = Some(both_u32(field, 4));
                found.links = both_u32(field, 12);
                found.owner = both_u32(field, 20);
                found.group = both_u32(field, 28);
            }
            b"SL" => target.field(field),
            b"TF" => found.times(field),
            b"CL" => found.moved_to = Some(both_u32(field, 4)),
            b"RE" => found.is_moved = true,
            b"ZF" | b"Z2" => {
                let size = match field.byte(3) {
                    1 => both_u32(field, 8).into(),
                    _ => field.u64_le(8),
                };
                found.packing = Some(Packing::Zisofs { size });
            }
            b"SF" => found.packing = Some(Packing::Sparse),
            _ => {}
        });
        found.name = found.name.filter(|name| !name.is_empty());
        found.target = target.text;
        (found, result.err())
    }

    fn times(&mut self, field: &[u8]) {
        let flags = field.byte(4);
        let len = if flags & 0x80 == 0 { 7 } else { 17 };
        let present = (0..7).filter(|bit| flags & (1 << bit) != 0);
        for (bit, time) in present.zip(field.part(5, 7 * 17).chunks_exact(len)) {
            let time = match len {
                7 => short_time(time),
                _ => long_time(time),
            };
            match bit {
                0 => self.created = time,
                1 => self.modified = time,
                2 => self.accessed = time,
                _ => {}
            }
        }
    }

    /// Complete what the record says about a file or folder.
    pub fn apply(self, node: &mut Node) {
        const TYPE: u32 = 0o170_000;
        const FILE: u32 = 0o100_000;
        const LINK: u32 = 0o120_000;
        let meta = &mut node.meta;
        meta.modified = self.modified.or(meta.modified);
        meta.accessed = self.accessed;
        meta.created = self.created;
        let Some(mode) = self.mode else {
            node.target = self.target.map(Name::Raw);
            return;
        };
        meta.unix_mode = Some(mode & 0o7777);
        meta.uid = Some(self.owner);
        meta.gid = Some(self.group);
        match mode & TYPE {
            _ if meta.kind.is_dir() => {}
            0 | FILE => {}
            LINK => node.target = Some(Name::Raw(self.target.unwrap_or_default())),
            _ => meta.kind = EntryKind::Special,
        }
    }
}

/// The target of a link, put together from its components.
#[derive(Default)]
struct Target {
    text: Option<Vec<u8>>,
    /// The next component follows without a slash, because the last one is not complete
    /// or is a slash itself.
    joins: bool,
}

impl Target {
    fn field(&mut self, field: &[u8]) {
        let mut rest = field.get(5..).unwrap_or_default();
        while let [flags, len, tail @ ..] = rest {
            let text = tail.part(0, (*len).into());
            rest = &tail[text.len()..];
            let is_first = self.text.is_none();
            let target = self.text.get_or_insert_default();
            if !is_first && !self.joins {
                target.push(b'/');
            }
            match flags & 0x0e {
                2 => target.push(b'.'),
                4 => target.extend(b".."),
                8 => target.push(b'/'),
                _ => target.extend(text),
            }
            // Some programs write `a//b` with the component for `/` in the middle.
            self.joins = flags & (1 | 8) != 0;
        }
    }
}

/// Pass all fields of a system use area and of its continuations to `found`.
fn each_field(area: &[u8], read: &ReadArea<'_>, mut found: impl FnMut(&[u8])) -> Result<()> {
    let mut area = std::borrow::Cow::Borrowed(area);
    for _ in 0..MAX_AREAS {
        let mut next = None;
        let mut rest = &area[..];
        // A length of less than four bytes is padding, or damage that every system
        // passes over.
        while rest.len() >= 4 && (4..=rest.len()).contains(&rest[2].into()) {
            let (field, tail) = rest.split_at(rest[2].into());
            rest = tail;
            match &field[..2] {
                b"CE" => {
                    let range = (both_u32(field, 12), both_u32(field, 20));
                    next = Some((both_u32(field, 4), range));
                }
                b"ST" => break,
                _ => found(field),
            }
        }
        let Some((block, range)) = next else {
            return Ok(());
        };
        area = read(block, range)?.into();
    }
    Err(Error::corrupt("the attributes of a file form a loop"))
}

/// Look at the record of the root folder itself. If the disc has Rock Ridge data, the
/// result is the number of bytes to skip in every system use area.
pub(crate) fn detect(area: &[u8], read: &ReadArea<'_>) -> Result<Option<usize>> {
    // On discs in the format of Video CDs something else comes first.
    let announced = [0, 14].into_iter().find(|&start| {
        let field = area.part(start, 7);
        field.part(0, 2) == b"SP" && field.part(4, 2) == [0xbe, 0xef]
    });
    let (start, skip) = match announced {
        Some(start) => (start, area.byte(start + 6).into()),
        // Old discs lack that field.
        None => (0, 0),
    };
    let mut is_present = false;
    let area = area.get(start..).unwrap_or_default();
    let result = each_field(area, read, |field| {
        let names = [&b"RRIP_1991A"[..], b"IEEE_P1282", b"IEEE_1282"];
        is_present |= match field.part(0, 2) {
            b"ER" => names.contains(&field.part(8, field.byte(4).into())),
            b"PX" | b"RR" => true,
            _ => false,
        };
    });
    match result {
        Err(e) if e.is_cancelled() => Err(e),
        // The announcement is often at the very end, where it is missing if the image is
        // cut off. Hardly anything else than Rock Ridge has fields like these.
        Err(_) => Ok((is_present || announced.is_some()).then_some(skip)),
        Ok(_) => Ok(is_present.then_some(skip)),
    }
}

#[cfg(test)]
mod tests {
    use super::Target;

    #[test]
    fn slashes_in_targets_are_kept() {
        const ROOT: &[u8] = &[8, 0];
        for (parts, expected) in [
            (&[ROOT, b"\x00\x01a", b"\x00\x01b"][..], "/a/b"),
            (&[b"\x00\x01a", ROOT, b"\x00\x01b"], "a//b"),
            (&[b"\x01\x01a", b"\x00\x01b", b"\x04\x00"], "ab/.."),
        ] {
            let mut target = Target::default();
            target.field(&[&b"SL\x00\x01\x00"[..], &parts.concat()].concat());
            assert_eq!(target.text.unwrap(), expected.as_bytes());
        }
    }
}
