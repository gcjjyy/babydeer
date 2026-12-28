//! Finding and reading the central directory.
//!
//! The list at the end of the archive decides what is in it. Everything else that
//! looks like an entry - left over from an earlier version, or put there to deceive
//! virus scanners - does not count.
//!
//! Three things can be wrong in otherwise healthy archives:
//!
//! * A program in front of the archive (self-extracting archives) shifts all offsets.
//!   The directory ends where the end record begins, which tells by how much.
//! * The Finder of macOS writes sizes and offsets beyond 4 GiB without the ZIP64
//!   fields they need, just cut off to 32 bits.
//! * More than 65,535 entries without ZIP64 give a wrong number of entries, so the
//!   size of the directory counts.

use babydeer_core::{
    Ctx, Error, ErrorCode, Result,
    source::{SharedSource, SourceExt},
};

use crate::{
    records::{
        CENTRAL, CENTRAL_LEN, DIGITAL_SIGNATURE, END, END_LEN, End, Fields, Header, LOCAL,
        LOCAL_LEN, Parsed, ZIP64_END_LEN, ZIP64_LOCATOR, ZIP64_LOCATOR_LEN, flag,
    },
    volumes::Volumes,
};

/// What was found at the end of an archive.
#[derive(Debug)]
pub(crate) struct Found {
    pub end: End,
    /// Where the first of the end records begins.
    pub position: u64,
    pub comment: Vec<u8>,
    pub zip64: bool,
    /// Number of bytes behind the archive.
    pub trailing: u64,
    /// They are not only zeros.
    pub has_data_behind: bool,
}

/// Look for the end record of an archive whose volumes begin at `starts`.
pub(crate) fn find_end(source: &SharedSource, starts: &[u64]) -> Result<Option<Found>> {
    const SEARCH: u64 = END_LEN as u64 + u16::MAX as u64;
    let mut start = source.size().saturating_sub(SEARCH);
    let mut tail = source.read_up_to_at(start, SEARCH as usize);
    // The last volume may be short and the one before it missing.
    if let (Err(e), Some(&last)) = (&tail, starts.last())
        && e.code() == ErrorCode::MissingVolume
        && last > start
    {
        start = last;
        tail = source.read_up_to_at(start, SEARCH as usize);
    }
    let tail = tail?;
    let mut second_best = None;
    // A comment may contain something that looks like an end record, and so may a file
    // stored at the end. The one that ends exactly with the archive is the best.
    for at in (0..tail.len().saturating_sub(END_LEN - 1)).rev() {
        let rest = &tail[at..];
        if !rest.starts_with(&END) {
            continue;
        }
        let Some((end, comment_len)) = End::parse(rest) else {
            continue;
        };
        let mut found = Found {
            end,
            position: start + at as u64,
            comment: Vec::new(),
            zip64: false,
            trailing: 0,
            has_data_behind: false,
        };
        found.widen(source, starts)?;
        if found.end.volume == 0 && found.locate(source, starts)?.is_none() {
            continue;
        }
        let behind = &rest[END_LEN..];
        found.comment = behind[..comment_len.min(behind.len())].to_vec();
        if comment_len == behind.len() {
            return Ok(Some(found));
        }
        found.trailing = behind.len().saturating_sub(comment_len) as u64;
        let mut rest = behind.iter().skip(comment_len);
        found.has_data_behind = rest.any(|&byte| byte != 0);
        second_best.get_or_insert(found);
    }
    Ok(second_best)
}

/// Where the central directory is.
pub(crate) struct Location {
    pub position: u64,
    pub len: u64,
    /// To be added to all offsets.
    pub shift: i64,
    /// There is something between the directory and the end record.
    pub gap: bool,
}

impl Found {
    /// Take values that did not fit from the ZIP64 record.
    fn widen(&mut self, source: &SharedSource, starts: &[u64]) -> Result<()> {
        let Some(at) = self.position.checked_sub(ZIP64_LOCATOR_LEN as u64) else {
            return Ok(());
        };
        let locator = source.read_up_to_at(at, ZIP64_LOCATOR_LEN)?;
        let Some(locator) = locator.strip_prefix(&ZIP64_LOCATOR) else {
            return Ok(());
        };
        let mut f = Fields(locator);
        let (Some(volume), Some(offset), Some(volumes)) = (f.u32(), f.u64(), f.u32()) else {
            return Ok(());
        };
        let stated = starts
            .get(volume as usize)
            .and_then(|start| start.checked_add(offset));
        // Like all offsets it can be shifted.
        let before = at.checked_sub(ZIP64_END_LEN as u64);
        for position in [stated, before].into_iter().flatten() {
            let record = source.read_up_to_at(position, ZIP64_END_LEN + 20)?;
            let Some(wide) = End::parse_wide(&record).filter(|_| position < at) else {
                continue;
            };
            if End::is_list_encrypted(&record) {
                return Err(Error::unsupported_method(
                    "the list of files is encrypted (PKWARE SecureZIP)",
                ));
            }
            self.zip64 = true;
            self.position = position;
            self.end.widen(&wide);
            // Some programs care only for one of the two records.
            if self.end != wide && self.locate(source, starts)?.is_none() {
                self.end = wide;
            }
            return Ok(());
        }
        // The record is in another volume. The number of volumes helps to find it.
        if self.end.volume == u32::from(u16::MAX) {
            self.end.volume = volumes.saturating_sub(1);
        }
        Ok(())
    }

    /// Find the directory. `None` if it is not where it should be.
    pub fn locate(&self, source: &SharedSource, starts: &[u64]) -> Result<Option<Location>> {
        let len = self.end.directory_size;
        let stated = starts
            .get(self.end.directory_volume as usize)
            .and_then(|start| start.checked_add(self.end.directory_offset));
        if len == 0 {
            return Ok((self.end.entries == 0).then_some(Location {
                position: self.position,
                len: 0,
                shift: 0,
                gap: false,
            }));
        }
        let begins_at = |at: u64| -> Result<bool> {
            Ok(at < self.position && source.read_up_to_at(at, 4)? == CENTRAL)
        };
        let Some(stated) = stated else {
            return Ok(None);
        };
        // Usually there is nothing in between, and most programs rely on that.
        if let Some(position) = self.position.checked_sub(len)
            && begins_at(position)?
        {
            let shift = position as i64 - stated as i64;
            return Ok(Some(Location {
                position,
                len,
                shift,
                gap: false,
            }));
        }
        if begins_at(stated)? {
            let room = self.position - stated;
            return Ok(Some(Location {
                position: stated,
                len: len.min(room),
                shift: 0,
                gap: len < room,
            }));
        }
        Ok(None)
    }
}

/// An entry as described by the directory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Record {
    pub header: Header,
    /// Place of name, extra fields and comment in [`Directory::bytes`].
    at: usize,
    lengths: [u16; 3],
    /// Position of the local header, unless it is impossible.
    pub position: Option<u64>,
    /// The next local header or whatever else follows; data has to end before it.
    pub limit: u64,
    /// Another entry has the same local header.
    pub is_shared: bool,
    /// Sizes were cut off to 32 bits.
    pub truncated_sizes: bool,
    /// CRC and size are not recorded anywhere.
    pub unverified: bool,
}

/// The list of entries.
#[derive(Debug, Default)]
pub(crate) struct Directory {
    bytes: Vec<u8>,
    pub records: Vec<Record>,
}

impl Directory {
    fn part(&self, record: &Record, index: usize) -> &[u8] {
        let before: usize = record.lengths[..index]
            .iter()
            .map(|&n| usize::from(n))
            .sum();
        let start = record.at + before;
        self.bytes
            .get(start..start + usize::from(record.lengths[index]))
            .unwrap_or_default()
    }

    pub fn name(&self, record: &Record) -> &[u8] {
        self.part(record, 0)
    }

    pub fn extra(&self, record: &Record) -> &[u8] {
        self.part(record, 1)
    }

    pub fn comment(&self, record: &Record) -> &[u8] {
        self.part(record, 2)
    }

    /// Add an entry found by other means, whose local header is at `position`.
    pub fn push(&mut self, entry: Parsed<'_>, position: Option<u64>) {
        let at = self.bytes.len();
        for part in [entry.name, entry.extra, entry.comment] {
            self.bytes.extend(part);
        }
        self.records.push(Record {
            position,
            ..Record::new(&entry, at)
        });
    }

    /// Read the directory that `found` leads to.
    pub fn read(volumes: &Volumes, found: &Found, ctx: &Ctx) -> Result<Self> {
        let source = &volumes.source;
        let Some(location) = found.locate(source, &volumes.starts)? else {
            return Err(Error::corrupt(
                "the list of files is not where the end of the archive says",
            ));
        };
        ctx.limits().check_decoder_memory(location.len)?;
        let bytes = source.read_vec_at(location.position, location.len as usize)?;
        let mut directory = Directory {
            bytes,
            records: Vec::new(),
        };
        let parsed = directory.parse(ctx)?;
        let rest = directory.bytes.get(parsed..).unwrap_or_default();
        let count = directory.records.len() as u64;
        let end = &found.end;
        let wrapped_count = !found.zip64 && count % (1 << 16) == end.entries;
        if count != end.entries && !wrapped_count {
            if count < end.entries && !rest.is_empty() {
                return Err(Error::corrupt(format!(
                    "the list of files is damaged after {count} entries"
                )));
            }
            let message = format!("the archive should have {} files, not {count}", end.entries);
            ctx.warn("wrong_file_count", message, None);
        }
        let has_rest = !rest.is_empty() && !rest.starts_with(&DIGITAL_SIGNATURE);
        if location.gap || has_rest {
            let message = "there is unknown data between the list of files and the end";
            ctx.warn("hidden_data", message, None);
        }
        if location.shift != 0 && location.shift % (1 << 32) == 0 && !found.zip64 {
            directory.restore_offsets(source, location.position, ctx)?;
        } else {
            directory.place(&volumes.starts, location.shift);
        }
        directory.find_overlaps(location.position);
        Ok(directory)
    }

    /// Split the bytes into records. Returns how many bytes could be used.
    fn parse(&mut self, ctx: &Ctx) -> Result<usize> {
        let mut at = 0;
        while let Some(entry) = self.bytes.get(at..).and_then(Parsed::central) {
            if self.records.len().is_multiple_of(4096) {
                ctx.check_cancelled()?;
                ctx.limits().check_entries(self.records.len() as u64)?;
            }
            self.records.push(Record::new(&entry, at + CENTRAL_LEN));
            at += CENTRAL_LEN + entry.len();
        }
        ctx.limits().check_entries(self.records.len() as u64)?;
        Ok(at)
    }

    fn place(&mut self, starts: &[u64], shift: i64) {
        for record in &mut self.records {
            record.position = starts
                .get(record.header.volume as usize)
                .and_then(|start| start.checked_add(record.header.offset))
                .and_then(|position| position.checked_add_signed(shift));
        }
    }

    /// Undo that offsets and packed sizes were cut off to 32 bits. The entries are in
    /// the order in which they are listed, and each begins with a signature.
    fn restore_offsets(&mut self, source: &SharedSource, end: u64, ctx: &Ctx) -> Result<()> {
        let mut earliest = 0;
        for record in &mut self.records {
            ctx.check_cancelled()?;
            let mut position = record.header.offset;
            while position < earliest
                || (position < end && source.read_up_to_at(position, 4)? != LOCAL)
            {
                position += 1 << 32;
            }
            record.position = (position < end).then_some(position);
            if record.position.is_some() {
                earliest = position + LOCAL_LEN as u64;
            }
        }
        let mut next = end;
        for record in self.records.iter_mut().rev() {
            let Some(position) = record.position else {
                continue;
            };
            let names = u64::from(record.lengths[0]) + u64::from(record.lengths[1]);
            let data = position + LOCAL_LEN as u64 + names;
            let room = next.saturating_sub(data);
            let packed = &mut record.header.packed;
            *packed += room.saturating_sub(*packed) >> 32 << 32;
            record.truncated_sizes = true;
            next = position;
        }
        Ok(())
    }

    /// Find out where the data of each entry has to end. Archives whose entries share
    /// data can unpack to many times the size that is possible otherwise
    /// (<https://www.bamsoftware.com/hacks/zipbomb/>), and they show different content
    /// to different programs.
    pub fn find_overlaps(&mut self, end: u64) {
        let mut order: Vec<(u64, usize)> = self
            .records
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((r.position?, i)))
            .collect();
        order.sort_unstable();
        for (n, &(position, index)) in order.iter().enumerate() {
            let next = order.get(n + 1).map(|next| next.0);
            let previous = n.checked_sub(1).map(|n| order[n].0);
            let record = &mut self.records[index];
            record.limit = next.unwrap_or(end);
            record.is_shared = [previous, next].contains(&Some(position));
        }
    }
}

impl Record {
    fn new(entry: &Parsed<'_>, at: usize) -> Self {
        // Made by version 2.1 on Unix with sizes behind the data: the Finder of macOS.
        let finder = entry.header.made_by == 0x0315 && entry.header.has(flag::DESCRIPTOR);
        Record {
            header: entry.header,
            at,
            lengths: [entry.name, entry.extra, entry.comment].map(|part| part.len() as u16),
            position: None,
            limit: u64::MAX,
            is_shared: false,
            truncated_sizes: finder,
            unverified: false,
        }
    }
}
