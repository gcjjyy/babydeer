//! Goes from one entry to the next.

use std::sync::Arc;

use babydeer_core::{Ctx, Error, Result, time::Timestamp};

use crate::{
    codec::is_about_data,
    sequence::{Text, Walker},
};

use super::{
    MAX_SPECIAL_LEN,
    header::{BLOCK_LEN, Block, Dialect, Header, until_zero},
    pax::{Globals, Records, decimal, time},
    sparse::{self, Map},
};

/// Records for all following entries must not need more memory than this.
const MAX_GLOBALS_LEN: usize = 64 << 10;

/// An entry with everything that is known about it.
#[derive(Debug, Clone)]
pub(crate) struct Member {
    /// Offset of the first header that belongs to it.
    pub(super) start: u64,
    pub(super) header: Header,
    pub(super) name: Text,
    pub(super) link: Text,
    /// Records in front of this entry.
    pub(super) records: Records,
    /// Records for this entry and all others.
    globals: Arc<Globals>,
    /// Offset and length of the content.
    pub(super) data: u64,
    pub(super) stored: u64,
    /// For sparse files.
    pub(super) map: Option<Map>,
}

impl Member {
    /// The value of a record.
    pub fn value(&self, key: &str) -> Option<&[u8]> {
        value(&self.records, &self.globals, key)
    }

    pub fn number(&self, key: &str) -> Option<u32> {
        self.value(key)
            .and_then(decimal)
            .and_then(|number| u32::try_from(number).ok())
    }

    pub fn time(&self, key: &str) -> Option<Timestamp> {
        self.value(key).and_then(time)
    }

    /// Whether only parts of the file are stored, and nobody knows where they belong.
    pub fn has_unknown_map(&self) -> bool {
        let is_about_parts =
            |key: &[u8]| key.starts_with(b"GNU.sparse.") && key != b"GNU.sparse.name";
        let is_sparse =
            self.header.kind() == b'S' || self.records.iter().any(|(key, _)| is_about_parts(key));
        is_sparse && self.map.is_none()
    }
}

/// An empty record in front of an entry hides that for all entries.
fn value<'a>(records: &'a Records, globals: &'a Globals, key: &str) -> Option<&'a [u8]> {
    let value = records.get(key).or_else(|| globals.get(key))?;
    (!value.is_empty()).then_some(value)
}

/// Finds the entries of an archive.
pub(crate) struct Scanner {
    pub(super) walker: Walker,
    globals: Arc<Globals>,
    /// Name of the archive.
    pub(super) label: Option<Vec<u8>>,
    /// Whether there were any records.
    pub(super) has_records: bool,
}

impl Scanner {
    pub fn begin(walker: Walker) -> Self {
        Scanner {
            walker,
            globals: Arc::default(),
            label: None,
            has_records: false,
        }
    }

    /// Records for all entries.
    pub fn global(&self, key: &str) -> Option<&[u8]> {
        self.globals.get(key)
    }

    /// Read the headers of the next entry.
    pub fn read_member(&mut self, ctx: &Ctx) -> Result<Option<Member>> {
        let mut records = Records::default();
        let (mut name, mut link) = (None, None);
        let mut start = None;
        let header = loop {
            let Some(header) = self.header(ctx)? else {
                return Ok(None);
            };
            start.get_or_insert(self.walker.at);
            self.walker.accept_header(BLOCK_LEN as u64);
            match header.kind() {
                b'L' => name = Some(Text::raw(until_zero(&self.special(&header)?).to_vec())),
                b'K' => link = Some(Text::raw(until_zero(&self.special(&header)?).to_vec())),
                // Solaris had records before POSIX. If there are several of these headers in
                // front of an entry, GNU tar and bsdtar use the last one.
                b'x' | b'X' => {
                    let data = self.special(&header)?;
                    records = self.records(&data)?;
                }
                b'g' => {
                    let data = self.special(&header)?;
                    let records = self.records(&data)?;
                    let globals = Arc::make_mut(&mut self.globals);
                    globals.add(records);
                    if globals.len() > MAX_GLOBALS_LEN {
                        return Err(Error::limit("there are too many global records"));
                    }
                }
                b'V' => {
                    self.label.get_or_insert_with(|| header.name());
                    self.skip(&header)?;
                }
                // Access rights and attributes of Solaris, and instructions for renaming
                // from a version of GNU tar of 1989.
                b'A' | b'E' | b'N' => self.skip(&header)?,
                _ => break header,
            }
        };
        let start = start.unwrap_or(self.walker.at);

        let globals = Arc::clone(&self.globals);
        let value = |key| value(&records, &globals, key);
        let size = match value("size") {
            Some(size) => decimal(size),
            None => header.size(),
        };
        let size = size.ok_or_else(|| Error::corrupt("the size of an entry is no number"))?;
        let recorded = |key| value(key).map(Text::declared);
        // For the sake of programs that do not know sparse files, those have another name in
        // all other places.
        let name = recorded("GNU.sparse.name")
            .or_else(|| recorded("path"))
            .or(name)
            .unwrap_or_else(|| Text::raw(header.name()));
        let link = recorded("linkpath")
            .or(link)
            .unwrap_or_else(|| Text::raw(header.link().to_vec()));

        // Links and folders usually have no content, whatever their header says. Archives
        // where links do contain the file again exist as well. Records, however, are
        // always right: they are newer than the programs with that habit.
        let stored = match header.kind() {
            b'1'..=b'6' if size > 0 && value("size").is_none() && self.is_at_entry()? => 0,
            _ => size,
        };
        let (map, stored) = self.map(&header, &records, stored)?;
        self.walker.begin_content(stored, BLOCK_LEN as u64);
        Ok(Some(Member {
            start,
            header,
            name,
            link,
            records,
            globals,
            data: self.walker.at,
            stored,
            map,
        }))
    }

    /// Read the map of a sparse file. Returns how much content is left behind it.
    fn map(
        &mut self,
        header: &Header,
        records: &Records,
        stored: u64,
    ) -> Result<(Option<Map>, u64)> {
        let from = self.walker.at;
        if header.kind() == b'S' && header.dialect() == Dialect::Gnu {
            let next_block = || self.block_of_map(from, MAX_SPECIAL_LEN);
            let (parts, size) = sparse::from_header(header.block(), next_block)?;
            return Ok((Some(Map::new(parts, size, stored)?), stored));
        }
        let size = records.get("GNU.sparse.realsize");
        let Some(size) = size.or_else(|| records.get("GNU.sparse.size")) else {
            return Ok((None, stored));
        };
        let invalid = || Error::corrupt("the size of a sparse file is no number");
        let size = decimal(size).ok_or_else(invalid)?;
        if records.get("GNU.sparse.major") == Some(b"1") {
            let max = stored.min(MAX_SPECIAL_LEN);
            let parts = sparse::from_content(|| self.block_of_map(from, max))?;
            let stored = stored.saturating_sub(self.walker.at - from);
            return Ok((Some(Map::new(parts, size, stored)?), stored));
        }
        let map = match sparse::from_records(records)? {
            Some(parts) => Some(Map::new(parts, size, stored)?),
            // A file consisting of nothing but a hole.
            None if stored == 0 => Some(Map::new(Vec::new(), size, 0)?),
            None => None,
        };
        Ok((map, stored))
    }

    /// The next header without going on to what is behind it.
    fn header(&mut self, ctx: &Ctx) -> Result<Option<Header>> {
        for count in 0u32.. {
            if count % 1024 == 0 {
                ctx.check_cancelled()?;
            }
            let mut block = [0; BLOCK_LEN];
            let len = self.walker.peek_header(&mut block)?;
            if len < BLOCK_LEN {
                return self.end(&block[..len]).map(|()| None);
            }
            if block == [0; BLOCK_LEN] {
                self.walker.complete();
                if self.walker.lenient {
                    // Another archive may follow.
                    self.walker.at += BLOCK_LEN as u64;
                    continue;
                }
                return Ok(None);
            }
            let header = Header::new(&block);
            return header.map(Some).ok_or_else(|| {
                Error::corrupt("the header of an entry is damaged: its checksum is wrong")
            });
        }
        Ok(None)
    }

    /// Decide whether the archive may end here, with `rest` behind the last block. The
    /// blocks of zeros are missing in some archives, but nothing else should be.
    fn end(&self, rest: &[u8]) -> Result<()> {
        self.walker.check_content()?;
        if !self.walker.is_complete && rest.iter().any(|byte| *byte != 0) {
            return Err(Error::truncated("the archive ends within a header"));
        }
        Ok(())
    }

    /// Whether an entry begins here, or the archive ends.
    fn is_at_entry(&self) -> Result<bool> {
        let mut block = [0; BLOCK_LEN];
        match self.walker.peek(&mut block) {
            Ok(len) => {
                Ok(len < BLOCK_LEN || block == [0; BLOCK_LEN] || Header::new(&block).is_some())
            }
            Err(e) if self.walker.lenient && is_about_data(&e) => Ok(true),
            Err(e) => Err(e),
        }
    }

    /// The next block of a map that begins at `from` and has at most `max` bytes.
    fn block_of_map(&mut self, from: u64, max: u64) -> Result<Block> {
        if self.walker.at - from >= max {
            return Err(Error::corrupt("the map of a sparse file is too long"));
        }
        let mut block = [0; BLOCK_LEN];
        if self.walker.peek(&mut block)? < BLOCK_LEN {
            return Err(Error::truncated("the archive ends within a header"));
        }
        self.walker.at += BLOCK_LEN as u64;
        Ok(block)
    }

    /// Go on behind the content of an entry that is not needed.
    fn skip(&mut self, header: &Header) -> Result<()> {
        let end = header.size().and_then(|size| {
            let size = size.checked_next_multiple_of(BLOCK_LEN as u64)?;
            self.walker.at.checked_add(size)
        });
        self.walker.at = end.ok_or_else(|| Error::corrupt("a header is damaged"))?;
        Ok(())
    }

    /// The content of an entry that says something about others.
    fn special(&mut self, header: &Header) -> Result<Vec<u8>> {
        let size = header.size();
        let size = size.ok_or_else(|| Error::corrupt("the size of a header is no number"))?;
        if size > MAX_SPECIAL_LEN {
            return Err(Error::limit("a header needs too much memory"));
        }
        self.walker.read(size as usize, BLOCK_LEN as u64)
    }

    fn records(&mut self, data: &[u8]) -> Result<Records> {
        self.has_records = true;
        let mut records = Records::default();
        match records.read(data) {
            Ok(()) => {}
            // The others are still useful.
            Err(_) if self.walker.lenient => self.walker.is_damaged = true,
            Err(e) => return Err(e),
        }
        Ok(records)
    }
}
