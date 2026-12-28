//! Recovering what is left of a damaged archive.
//!
//! Without a usable central directory the local headers have to do. They are found by
//! their signature, and each tells how long its data is. If the sizes are stored
//! behind the data, the descriptor there gives itself away: it contains the distance
//! to the beginning of the data. What only the central directory knows, such as
//! permissions and comments, is taken from the parts of it that can still be read.

use std::collections::HashMap;

use babydeer_core::{
    Ctx, ErrorCode, Result,
    source::{SharedSource, SourceExt},
};

use crate::{
    directory::Directory,
    methods,
    records::{
        CENTRAL, CENTRAL_LEN, DESCRIPTOR, END, Fields, Header, LOCAL, LOCAL_LEN, Parsed, ZIP64_END,
        flag, local_start,
    },
};

/// Collect the entries of `source` from their local headers.
pub(crate) fn scan(source: &SharedSource, ctx: &Ctx) -> Result<Directory> {
    let mut scanner = Scanner {
        source,
        ctx,
        window: Vec::new(),
        start: 0,
        patience: source.size().saturating_mul(4).max(16 << 20),
    };
    let mut found: Vec<Salvaged> = Vec::new();
    let mut listed: Vec<Listed> = Vec::new();
    let mut at = 0;
    while let Some(position) = scanner.next(at, &[LOCAL, CENTRAL])? {
        ctx.limits()
            .check_entries((found.len() + listed.len()) as u64)?;
        at = position + 4;
        let (entry, end) = if let Some(entry) = Listed::read(&mut scanner, position)? {
            let len = CENTRAL_LEN + entry.name.len() + entry.extra.len() + entry.comment.len();
            listed.push(entry);
            (None, position + len as u64)
        } else {
            scanner.entry(position)?
        };
        at = at.max(end);
        found.extend(entry);
    }
    Ok(merge(found, listed, source.size()))
}

/// An entry as described by its local header, or by a descriptor.
struct Salvaged {
    position: u64,
    header: Header,
    name: Vec<u8>,
    extra: Vec<u8>,
    /// CRC and size are known.
    verified: bool,
}

/// A record of the central directory.
struct Listed {
    header: Header,
    name: Vec<u8>,
    extra: Vec<u8>,
    comment: Vec<u8>,
}

impl Listed {
    fn read(scanner: &mut Scanner<'_>, position: u64) -> Result<Option<Self>> {
        let view = scanner.view(position, CENTRAL_LEN + 3 * usize::from(u16::MAX))?;
        Ok(Parsed::central(view).map(|entry| Listed {
            header: entry.header,
            name: entry.name.to_vec(),
            extra: entry.extra.to_vec(),
            comment: entry.comment.to_vec(),
        }))
    }
}

fn merge(found: Vec<Salvaged>, listed: Vec<Listed>, size: u64) -> Directory {
    let mut by_name: HashMap<&[u8], Vec<usize>> = HashMap::new();
    for (i, entry) in listed.iter().enumerate() {
        by_name.entry(&entry.name).or_default().push(i);
    }
    let mut used = vec![false; listed.len()];
    let mut directory = Directory::default();
    for entry in &found {
        // Of several entries with the same name take the one that is meant, or else
        // the next one: offsets are useless if a part of the archive is missing.
        let same = by_name.get(&*entry.name).map_or(&[][..], Vec::as_slice);
        let unused = || same.iter().copied().filter(|&i| !used[i]);
        let twin = unused()
            .find(|&i| listed[i].header.offset == entry.position)
            .or_else(|| unused().next());
        let mut header = entry.header;
        let mut verified = entry.verified;
        let twin = twin.map(|i| {
            used[i] = true;
            &listed[i]
        });
        if let Some(twin) = twin {
            header.made_by = twin.header.made_by;
            header.internal = twin.header.internal;
            header.external = twin.header.external;
            if !verified && twin.header.packed <= header.packed {
                header.crc = twin.header.crc;
                header.packed = twin.header.packed;
                header.size = twin.header.size;
                verified = true;
            }
        }
        let parsed = Parsed {
            header,
            name: &entry.name,
            extra: twin.map_or(&entry.extra, |twin| &twin.extra),
            comment: twin.map_or(&[], |twin| &twin.comment),
        };
        directory.push(parsed, Some(entry.position));
        if let Some(record) = directory.records.last_mut() {
            record.unverified = !verified;
        }
    }
    // Their data is lost, but it is good to know that they were there.
    for (entry, _) in listed.iter().zip(&used).filter(|(_, used)| !**used) {
        let parsed = Parsed {
            header: entry.header,
            name: &entry.name,
            extra: &entry.extra,
            comment: &entry.comment,
        };
        directory.push(parsed, None);
    }
    directory.find_overlaps(size);
    directory
}

/// Looks for signatures while reading forward in large steps.
struct Scanner<'a> {
    source: &'a SharedSource,
    ctx: &'a Ctx,
    window: Vec<u8>,
    start: u64,
    /// How many bytes may still be searched in vain, so that an archive made of nothing
    /// but beginnings is not read once for each of them.
    patience: u64,
}

impl Scanner<'_> {
    /// The bytes from `at` on, at least `len` of them unless the source ends.
    fn view(&mut self, at: u64, len: usize) -> Result<&[u8]> {
        const STEP: usize = 1 << 20;
        let missing = at < self.start || {
            let end = self.start + self.window.len() as u64;
            at + len as u64 > end && end < self.source.size()
        };
        if missing {
            self.ctx.check_cancelled()?;
            let step = STEP.max(len);
            self.window = match self.source.read_up_to_at(at, step) {
                Ok(window) => window,
                Err(e) if e.code() == ErrorCode::Cancelled => return Err(e),
                // Missing volumes and bad sectors: go on behind them.
                Err(_) => {
                    let rest = self.source.size().saturating_sub(at);
                    vec![0; rest.min(step as u64) as usize]
                }
            };
            self.start = at;
        }
        let from = usize::try_from(at - self.start).unwrap_or(usize::MAX);
        Ok(self.window.get(from..).unwrap_or_default())
    }

    /// Whether the data of an entry can end at `at`: a header follows, or nothing at all,
    /// or a descriptor. The window stays where it is.
    fn is_end(&self, at: u64, has_descriptor: bool) -> Result<bool> {
        let behind = match self.source.read_up_to_at(at, 24) {
            Ok(behind) => behind,
            Err(e) if e.code() == ErrorCode::Cancelled => return Err(e),
            Err(_) => return Ok(false),
        };
        let left = self.source.size().checked_sub(at);
        // Descriptors have two lengths and not always a signature.
        let places: &[usize] = if has_descriptor { &[0, 12, 20] } else { &[0] };
        Ok(places.iter().any(|&place| {
            let header = behind.get(place..).unwrap_or_default();
            header.starts_with(b"PK") || left == Some(place as u64)
        }))
    }

    /// The next of these signatures, starting the search at `at`.
    fn next(&mut self, mut at: u64, wanted: &[[u8; 4]]) -> Result<Option<u64>> {
        loop {
            let view = self.view(at, 4)?;
            if view.len() < 4 {
                return Ok(None);
            }
            let found = view
                .windows(4)
                .position(|four| four[0] == b'P' && wanted.iter().any(|w| w == four));
            if let Some(found) = found {
                return Ok(Some(at + found as u64));
            }
            at += view.len() as u64 - 3;
        }
    }

    /// The entry whose local header may be at `position`, and where to go on.
    fn entry(&mut self, position: u64) -> Result<(Option<Salvaged>, u64)> {
        let nothing = (None, position + 4);
        let view = self.view(position, LOCAL_LEN + 2 * usize::from(u16::MAX))?;
        let Some((_, lengths)) = local_start(view) else {
            return Ok(nothing);
        };
        let Some(parsed) = Parsed::local(view) else {
            return Ok(nothing);
        };
        if !is_plausible(&parsed) {
            return Ok(nothing);
        }
        let mut entry = Salvaged {
            position,
            header: parsed.header,
            name: parsed.name.to_vec(),
            extra: parsed.extra.to_vec(),
            verified: true,
        };
        let data = position + (LOCAL_LEN + lengths[0] + lengths[1]) as u64;
        let has_descriptor = entry.header.has(flag::DESCRIPTOR);
        if !has_descriptor || entry.header.packed > 0 {
            let end = data.saturating_add(entry.header.packed);
            // Otherwise the size is damaged, or the rest is missing. Reading the entry
            // will show how much of it is good.
            let next = if self.is_end(end, has_descriptor)? {
                end
            } else {
                data
            };
            return Ok((Some(entry), next));
        }
        let end = self.find_descriptor(data, &mut entry)?;
        Ok((Some(entry), end))
    }

    /// Learn the sizes of an entry from the descriptor behind its data. Returns where
    /// that ends.
    fn find_descriptor(&mut self, data: u64, entry: &mut Salvaged) -> Result<u64> {
        let wanted = [DESCRIPTOR, LOCAL, CENTRAL, END, ZIP64_END];
        // An archive inside this one has headers as well.
        let mut first_other = None;
        let mut at = data;
        while let Some(found) = self.next(at, &wanted)? {
            if first_other.is_some_and(|first| found - first > self.patience) {
                break;
            }
            at = found + 4;
            let begins_here = self.view(found, 4)?.starts_with(&DESCRIPTOR);
            // Without a signature it stands right in front of the next header.
            let places = if begins_here {
                [Some((found, 4, false)), Some((found, 4, true))]
            } else {
                first_other.get_or_insert(found);
                let before = |len| found.checked_sub(len).filter(|&at| at >= data);
                [
                    before(12).map(|at| (at, 0, false)),
                    before(20).map(|at| (at, 0, true)),
                ]
            };
            let mut best: Option<(Descriptor, (bool, bool))> = None;
            for (place, skip, wide) in places.into_iter().flatten() {
                let view = self.view(place, 32)?;
                let Some(sizes) = Descriptor::read(view, skip, wide) else {
                    continue;
                };
                if sizes.packed != place - data {
                    continue;
                }
                // Both lengths can make sense. The next header has to follow, and if
                // it is damaged: a size of zero is the upper half of the packed size.
                let behind = view.get(sizes.len..).unwrap_or_default();
                let is_followed = behind.is_empty() || behind.starts_with(b"PK");
                let rank = (is_followed, sizes.size > 0 || sizes.packed == 0);
                if best.as_ref().is_none_or(|(_, other)| rank > *other) {
                    best = Some((sizes, rank));
                }
            }
            if let Some((sizes, _)) = best {
                entry.header.crc = sizes.crc;
                entry.header.packed = sizes.packed;
                entry.header.size = sizes.size;
                let place = data + sizes.packed;
                return Ok(place + sizes.len as u64);
            }
        }
        let end = first_other.unwrap_or(self.source.size());
        self.patience = self.patience.saturating_sub(self.source.size() - end);
        entry.header.packed = end - data;
        entry.verified = false;
        Ok(end)
    }
}

/// What stands behind the data of an entry.
struct Descriptor {
    crc: u32,
    packed: u64,
    size: u64,
    /// Length of the descriptor itself.
    len: usize,
}

impl Descriptor {
    fn read(view: &[u8], skip: usize, wide: bool) -> Option<Self> {
        let mut f = Fields(view.get(skip..)?);
        let crc = f.u32()?;
        Some(if wide {
            Descriptor {
                crc,
                packed: f.u64()?,
                size: f.u64()?,
                len: skip + 20,
            }
        } else {
            Descriptor {
                crc,
                packed: f.u32()?.into(),
                size: f.u32()?.into(),
                len: skip + 12,
            }
        })
    }
}

fn is_plausible(entry: &Parsed<'_>) -> bool {
    entry.header.needed & 0xff <= 63
        && methods::is_known(entry.header.method)
        && !entry.name.is_empty()
        && !entry.name.iter().any(|&b| b < b' ')
}
