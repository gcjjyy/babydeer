//! RAR 1.3, written by the DOS release 1.402, before the block format of 1.5.
//!
//! Layout and rolling checksum from the [PSX-SPX format description](https://psx-spx.consoledev.net/dev/ps1/cdr/cdromfileformats/compression/#rar-v13-march-1994-used-only-in-rar-1402).
//! Verified against RAR 4.20 for Linux. There is no freely documented compression
//! algorithm for these archives. Only complete, unencrypted stored files are read.

use crate::fields::Fields;
use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Metadata, Result,
    charset::NameDecoder,
    format::{Input, OpenOptions},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
    time,
};
use std::{
    io::{self, Read},
    sync::Arc,
};

const FIXED: usize = 21;
const COMMENT: u8 = 8;

struct Member {
    start: u64,
    packed: u64,
    size: u64,
    name: Vec<u8>,
    flags: u8,
    method: u8,
    expected: u16,
    meta: Metadata,
}

impl Member {
    fn parse(source: &SharedSource, at: u64) -> Result<Self> {
        let head = source.read_vec_at(at, FIXED)?;
        let mut f = Fields::new(&head);
        let packed = u64::from(f.u32()?);
        let size = u64::from(f.u32()?);
        let expected = f.u16()?;
        let len = usize::from(f.u16()?);
        let (clock, date) = (f.u16()?, f.u16()?);
        let attributes = f.u8()?;
        let flags = f.u8()?;
        let version = f.u8()?;
        let name_len = usize::from(f.u8()?);
        let method = f.u8()?;
        if len < FIXED + name_len || name_len == 0 || version > 2 {
            return Err(Error::corrupt("invalid early RAR file header"));
        }
        let variable = source.read_vec_at(at + FIXED as u64, len - FIXED)?;
        let mut data = Fields::new(&variable);
        if flags & COMMENT != 0 {
            let comment_size = usize::from(data.u16()?);
            data.take(comment_size)?;
        }
        let name = data.take(name_len)?.to_vec();
        if name.contains(&0) {
            return Err(Error::corrupt("invalid early RAR filename"));
        }
        let folder = attributes & 0x10 != 0;
        if folder && (size != 0 || packed != 0) {
            return Err(Error::corrupt("early RAR directory contains file data"));
        }
        let meta = Metadata {
            kind: if folder {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            modified: time::from_dos(date, clock),
            dos_attributes: Some(attributes.into()),
            ..Metadata::default()
        };
        Ok(Self {
            start: at + len as u64,
            packed,
            size,
            name,
            flags,
            method,
            expected,
            meta,
        })
    }

    fn read(&self, source: &SharedSource) -> Result<Box<dyn Read>> {
        if self.method != 0 || self.flags & !COMMENT != 0 {
            return Err(Error::unsupported_method(
                "only unencrypted stored files of RAR 1.3 are supported",
            ));
        }
        if self.packed != self.size {
            return Err(Error::corrupt("stored RAR file has inconsistent sizes"));
        }
        let data = source.cursor_at(self.start, self.packed);
        Ok(Box::new(Checked {
            input: VerifyingReader::new(data, Some(self.size), None),
            sum: 0,
            expected: self.expected,
        }))
    }
}

struct Contents {
    source: SharedSource,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    members: Vec<Member>,
}

struct Reader(Arc<Contents>);

pub(crate) fn open(
    input: Input,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<Box<dyn ArchiveReader>> {
    let source = input.source;
    let bytes = source.read_vec_at(4, 3)?;
    let mut main = Fields::new(&bytes);
    let mut at = u64::from(main.u16()?);
    let flags = main.u8()?;
    if flags & 1 != 0 {
        return Err(Error::unsupported_format(
            "multi-volume archives of RAR 1.3 are not supported",
        ));
    }
    if at < 7 || at > source.size() {
        return Err(Error::corrupt("invalid early RAR archive header"));
    }
    let mut members = Vec::new();
    let mut damaged = false;
    while at < source.size() {
        ctx.check_cancelled()?;
        ctx.limits().check_entries(members.len() as u64 + 1)?;
        let member = match Member::parse(&source, at) {
            Err(error) if options.lenient && !members.is_empty() && !error.is_fatal() => {
                damaged = true;
                break;
            }
            result => result?,
        };
        at = member
            .start
            .checked_add(member.packed)
            .ok_or_else(|| Error::corrupt("invalid early RAR size"))?;
        members.push(member);
        if at > source.size() {
            if !options.lenient {
                return Err(Error::truncated("missing early RAR file data"));
            }
            damaged = true;
        }
    }
    let names = NameDecoder::new(
        members.iter().map(|m| m.name.as_slice()),
        options.encoding,
        options.locale.as_deref(),
    );
    let entries: Vec<_> = members
        .iter_mut()
        .enumerate()
        .map(|(index, m)| {
            let path = names.decode_windows_path(&m.name);
            Entry {
                index,
                path: path.trim_end_matches('/').to_owned(),
                meta: std::mem::take(&mut m.meta),
                size: Some(m.size),
                packed_size: Some(m.packed),
                method: Some(if m.method == 0 {
                    "Store".into()
                } else {
                    format!("RAR 1.3 method {}", m.method)
                }),
                encrypted: m.flags & 4 != 0,
                raw_path: (!m.name.is_ascii()).then(|| std::mem::take(&mut m.name)),
                ..Entry::default()
            }
        })
        .collect();
    let info = ArchiveInfo {
        format: "rar".into(),
        variant: Some("RAR 1.3".into()),
        encrypted: entries.iter().any(|entry| entry.encrypted),
        name_encoding: entries
            .iter()
            .any(|entry| entry.raw_path.is_some())
            .then(|| names.code_page().label()),
        damaged,
        ..ArchiveInfo::default()
    };
    Ok(Box::new(Reader(Arc::new(Contents {
        source,
        info,
        entries,
        members,
    }))))
}

impl ArchiveReader for Reader {
    fn info(&self) -> &ArchiveInfo {
        &self.0.info
    }
    fn entries(&self) -> &[Entry] {
        &self.0.entries
    }
    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(Self(Arc::clone(&self.0))))
    }
    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        for (entry, member) in self.0.entries.iter().zip(&self.0.members) {
            if !selection.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            if deliver(sink, entry, member.read(&self.0.source))? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }
}

struct Checked<R> {
    input: R,
    expected: u16,
    sum: u16,
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        if n == 0 && !buf.is_empty() && self.sum != self.expected {
            return Err(Error::checksum("wrong RAR 1.3 checksum").into());
        }
        for &byte in &buf[..n] {
            self.sum = self.sum.wrapping_add(u16::from(byte)).rotate_left(1);
        }
        Ok(n)
    }
}
