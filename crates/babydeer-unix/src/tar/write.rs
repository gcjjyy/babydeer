//! Writes archives.

use std::{
    borrow::Cow,
    io::{self, Read, Write},
};

use babydeer_core::{
    Ctx, EntryKind, Error, ErrorCode, Metadata, Result,
    source::SourceExt,
    time::to_unix_nanos,
    writer::{
        ArchiveWriter, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry, WriteSummary,
    },
};

use crate::codec::Encode;

use super::{
    header::{BLOCK_LEN, Fields, LINK_LEN, MAX_ID, MAX_SIZE, NAME_LEN, PREFIX_LEN, USER_LEN},
    pax::{Records, time_text},
    read::{RAW_FORMAT, RawMember},
};

/// GNU tar fills up archives to a multiple of 20 blocks, as tapes needed it.
const RECORD_LEN: u64 = 20 * BLOCK_LEN as u64;

/// Content is read in portions of this size, always filled.
const PORTION: usize = 256 << 10;

/// What can be chosen when making an archive.
#[derive(Debug, Clone, Default)]
pub(crate) struct TarOptions {
    /// Store fractions of seconds.
    pub precise_times: bool,
    pub comment: Option<String>,
}

pub(crate) struct TarWriter {
    output: Box<dyn Encode>,
    written: u64,
    precise_times: bool,
    summary: WriteSummary,
    buffer: Vec<u8>,
}

/// An entry without its content.
struct Description<'a> {
    kind: u8,
    path: &'a str,
    target: &'a str,
    meta: &'a Metadata,
    /// Length of the content.
    stored: u64,
    device: (u32, u32),
    precise_times: bool,
    /// Taken over from another archive.
    records: Records,
}

/// Records that follow from the other properties of an entry.
fn is_derived(key: &[u8]) -> bool {
    matches!(
        key,
        b"path"
            | b"linkpath"
            | b"size"
            | b"uid"
            | b"gid"
            | b"uname"
            | b"gname"
            | b"mtime"
            | b"hdrcharset"
    ) || key.starts_with(b"GNU.sparse.")
}

impl TarWriter {
    pub fn new(output: Box<dyn Encode>, options: &TarOptions) -> Result<Self> {
        let mut writer = TarWriter {
            output,
            written: 0,
            precise_times: options.precise_times,
            summary: WriteSummary::default(),
            buffer: Vec::new(),
        };
        if let Some(comment) = &options.comment {
            let mut records = Records::default();
            records.push("comment", comment.as_bytes());
            writer.write_records(b'g', "pax_global_header", 0, &records)?;
        }
        Ok(writer)
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.output.write_all(data)?;
        self.written += data.len() as u64;
        Ok(())
    }

    /// Fill up the current block with zeros.
    fn pad(&mut self) -> Result<()> {
        let missing = self.written.next_multiple_of(BLOCK_LEN as u64) - self.written;
        self.write(&[0; BLOCK_LEN][..missing as usize])
    }

    fn write_records(
        &mut self,
        kind: u8,
        name: &str,
        modified: u64,
        records: &Records,
    ) -> Result<()> {
        let data = records.to_bytes();
        let fields = Fields {
            kind,
            name: name.as_bytes(),
            mode: 0o644,
            size: data.len() as u64,
            modified,
            ..Fields::default()
        };
        self.write(&fields.to_block())?;
        self.write(&data)?;
        self.pad()
    }

    fn write_header(&mut self, entry: Description<'_>) -> Result<()> {
        let Description {
            kind,
            path,
            target,
            meta,
            stored,
            device,
            precise_times,
            mut records,
        } = entry;

        let is_folder = meta.kind.is_dir();
        let name = if is_folder {
            Cow::Owned(format!("{path}/"))
        } else {
            Cow::Borrowed(path)
        };
        let split = split_name(name.as_bytes());
        // Without this record it would be up to the reader to guess the encoding.
        if split.is_none() || !name.is_ascii() {
            records.push("path", name.as_bytes());
        }
        let (prefix, short_name) = split.unwrap_or((b"", cut(name.as_bytes(), NAME_LEN)));
        if target.len() > LINK_LEN || !target.is_ascii() {
            records.push("linkpath", target);
        }

        let mut small = |key: &str, value: u64, max: u64| {
            if value > max {
                records.push(key, value.to_string());
                return 0;
            }
            value
        };
        let size = small("size", stored, MAX_SIZE);
        let user_id = small("uid", meta.uid.unwrap_or(0).into(), MAX_ID);
        let group_id = small("gid", meta.gid.unwrap_or(0).into(), MAX_ID);
        let (user, group) = (meta.user.as_deref(), meta.group.as_deref());
        let (user, group) = (user.unwrap_or_default(), group.unwrap_or_default());
        for (key, text) in [("uname", user), ("gname", group)] {
            if text.len() > USER_LEN || !text.is_ascii() {
                records.push(key, text);
            }
        }
        let mut modified = 0;
        if let Some(time) = meta.modified {
            let (seconds, nanos) = to_unix_nanos(time);
            let in_header = u64::try_from(seconds).ok().filter(|time| *time <= MAX_SIZE);
            modified = in_header.unwrap_or(0);
            if precise_times && nanos != 0 {
                records.push("mtime", time_text(time));
            } else if in_header.is_none() {
                records.push("mtime", seconds.to_string());
            }
        }

        if !records.is_empty() {
            let base = path.rsplit('/').next().unwrap_or(path);
            let name = format!("PaxHeaders/{base}");
            let name = String::from_utf8_lossy(cut(name.as_bytes(), NAME_LEN - 3)).into_owned();
            self.write_records(b'x', &name, modified, &records)?;
        }
        let fields = Fields {
            kind,
            name: short_name,
            prefix,
            link: cut(target.as_bytes(), LINK_LEN),
            mode: meta.unix_mode.unwrap_or(match &meta.kind {
                EntryKind::Directory => 0o755,
                EntryKind::Symlink { .. } => 0o777,
                _ => 0o644,
            }) & 0o7777,
            user_id,
            group_id,
            user: cut(user.as_bytes(), USER_LEN),
            group: cut(group.as_bytes(), USER_LEN),
            size,
            modified,
            device,
        };
        self.write(&fields.to_block())
    }

    fn add_file(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry {
            path,
            meta,
            mut data,
        } = entry;
        // Taken out so that writing does not get in the way.
        let mut buffer = std::mem::take(&mut self.buffer);
        buffer.resize(PORTION, 0);
        // As long as there is no header, a file that cannot be read is just left out.
        let result = data.sized(ctx).and_then(|(size, content)| {
            let mut content = ProgressReader::new(content.take(size), ctx);
            let first = fill(&mut content, &mut buffer)?;
            Ok((size, content, first))
        });
        let (size, mut content, mut len) = match result {
            Ok(result) => result,
            Err(e) if e.is_cancelled() => return Err(e),
            Err(e) => {
                self.fail(path, &e, ctx);
                return Ok(());
            }
        };
        self.write_header(Description {
            kind: b'0',
            path: &path,
            target: "",
            meta: &meta,
            stored: size,
            device: (0, 0),
            precise_times: self.precise_times,
            records: Records::default(),
        })?;
        let mut left = size;
        let mut failure = None;
        while left > 0 {
            if len == 0 && failure.is_none() {
                failure = Some(Error::new(
                    ErrorCode::Io,
                    "the file became shorter while it was being read",
                ));
            }
            if failure.is_some() {
                ctx.check_cancelled()?;
                buffer.fill(0);
                len = buffer.len();
            }
            let part = &buffer[..usize::try_from(left).unwrap_or(usize::MAX).min(len)];
            self.write(part)?;
            left -= part.len() as u64;
            if left > 0 && failure.is_none() {
                match fill(&mut content, &mut buffer) {
                    Ok(n) => len = n,
                    Err(e) if e.is_cancelled() => return Err(e),
                    Err(e) => failure = Some(e),
                }
            }
        }
        self.pad()?;
        self.buffer = buffer;
        self.summary.entries += 1;
        self.summary.input_bytes += size;
        match failure {
            Some(e) => self.fail(path, &e, ctx),
            None => ctx.finish_entry(&path, Ok(())),
        }
        Ok(())
    }

    fn fail(&mut self, path: String, error: &Error, ctx: &Ctx) {
        ctx.finish_entry(&path, Err(error));
        self.summary.failures.push(InputFailure::new(path, error));
    }

    /// Take over an entry from another archive with everything it has.
    fn add_raw(&mut self, path: &str, meta: &Metadata, raw: RawEntry, ctx: &Ctx) -> Result<()> {
        let is_ours = raw.format == RAW_FORMAT;
        let member = raw.payload.downcast::<RawMember>().ok().filter(|_| is_ours);
        let raw_member = member.ok_or_else(|| Error::internal("raw entry of another format"))?;
        let member = raw_member.read(ctx)?;
        let is_part = member.header.kind() == b'M' || member.has_unknown_map();
        if meta.kind.is_file() && is_part {
            return Err(Error::unsupported_operation(
                "a part of a file cannot be moved to another archive",
            ));
        }
        let mut records = member.records;
        let precise_times = self.precise_times || records.get("mtime").is_some();
        records.retain(|key| !is_derived(key));

        let mut stored = 0;
        let mut map = Vec::new();
        if meta.kind.is_file() {
            stored = member.stored;
            if let Some(sparse) = &member.map {
                map = sparse.to_content();
                records.push("GNU.sparse.major", "1");
                records.push("GNU.sparse.minor", "0");
                records.push("GNU.sparse.name", path);
                records.push("GNU.sparse.realsize", sparse.size.to_string());
            }
        }
        let kind = match &meta.kind {
            EntryKind::File if member.header.kind() == b'7' => b'7',
            EntryKind::File => b'0',
            EntryKind::Special => member.header.kind(),
            other => kind_of(other),
        };
        self.write_header(Description {
            kind,
            path,
            target: target_of(&meta.kind),
            meta,
            stored: stored + map.len() as u64,
            device: member.header.device(),
            precise_times,
            records,
        })?;
        self.write(&map)?;

        let size = raw.size.unwrap_or(0);
        let content = raw_member.source().cursor_at(member.data, stored);
        let mut content = ProgressReader::scaled(content, ctx, stored, size);
        let mut buffer = std::mem::take(&mut self.buffer);
        buffer.resize(PORTION, 0);
        let mut left = stored;
        while left > 0 {
            let len = fill(&mut content, &mut buffer)?;
            if len == 0 {
                return Err(Error::truncated("the archive ends within a file"));
            }
            self.write(&buffer[..len])?;
            left -= len as u64;
        }
        self.pad()?;
        self.buffer = buffer;
        self.summary.input_bytes += size;
        Ok(())
    }
}

fn kind_of(kind: &EntryKind) -> u8 {
    match kind {
        EntryKind::Hardlink { .. } | EntryKind::Copy { .. } => b'1',
        EntryKind::Symlink { .. } => b'2',
        EntryKind::Directory => b'5',
        EntryKind::File | EntryKind::Special => b'0',
    }
}

fn target_of(kind: &EntryKind) -> &str {
    match kind {
        EntryKind::Hardlink { target }
        | EntryKind::Copy { target }
        | EntryKind::Symlink { target } => target,
        EntryKind::File | EntryKind::Directory | EntryKind::Special => "",
    }
}

/// Split a name between the two fields of the header, if it fits.
fn split_name(name: &[u8]) -> Option<(&[u8], &[u8])> {
    if name.len() <= NAME_LEN {
        return Some((b"", name));
    }
    // The slash in between is not stored.
    let slashes = name.iter().enumerate().filter(|(_, byte)| **byte == b'/');
    slashes
        .map(|(at, _)| (&name[..at], &name[at + 1..]))
        .find(|(prefix, rest)| {
            !prefix.is_empty()
                && prefix.len() <= PREFIX_LEN
                && !rest.is_empty()
                && rest.len() <= NAME_LEN
        })
}

/// At most `max` bytes, without a part of a character at the end.
fn cut(text: &[u8], max: usize) -> &[u8] {
    let is_boundary = |at: &usize| text.get(*at).is_none_or(|byte| byte & 0xc0 != 0x80);
    let end = (0..=max.min(text.len())).rev().find(is_boundary);
    &text[..end.unwrap_or(0)]
}

/// Fill the buffer with as much as there is.
fn fill(content: &mut impl Read, buffer: &mut [u8]) -> Result<usize> {
    let mut len = 0;
    while len < buffer.len() {
        match content.read(&mut buffer[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(len)
}

impl ArchiveWriter for TarWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        ctx.check_cancelled()?;
        let NewEntry { path, meta, data } = entry;
        if path.contains('\0') || target_of(&meta.kind).contains('\0') {
            return Err(Error::invalid_argument("the name contains a zero").with_entry(path));
        }
        match data {
            EntryData::Raw(raw) => self.add_raw(&path, &meta, raw, ctx)?,
            data if meta.kind.is_file() => {
                return self.add_file(NewEntry { path, meta, data }, ctx);
            }
            _ if meta.kind == EntryKind::Special => {
                return Err(Error::unsupported_operation(
                    "devices can only be taken over from another tar archive",
                ));
            }
            _ => self.write_header(Description {
                kind: kind_of(&meta.kind),
                path: &path,
                target: target_of(&meta.kind),
                meta: &meta,
                stored: 0,
                device: (0, 0),
                precise_times: self.precise_times,
                records: Records::default(),
            })?,
        }
        self.summary.entries += 1;
        ctx.finish_entry(&path, Ok(()));
        Ok(())
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        ctx.check_cancelled()?;
        let end = (self.written + 2 * BLOCK_LEN as u64).next_multiple_of(RECORD_LEN);
        self.write(&vec![0; (end - self.written) as usize])?;
        let output = self.output.finish()?;
        self.summary.output_bytes = output.len();
        self.summary.files = output.commit()?;
        Ok(self.summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_are_split_at_a_slash() {
        let part = |len: usize| "x".repeat(len);
        assert_eq!(split_name(b"short"), Some((&b""[..], &b"short"[..])));
        let name = format!("{}/{}", part(155), part(100));
        let (prefix, rest) = split_name(name.as_bytes()).unwrap();
        assert_eq!((prefix.len(), rest.len()), (155, 100));
        for name in [
            part(101),
            format!("{}/{}", part(156), part(100)),
            format!("{}/{}", part(20), part(101)),
            // The slash at the end of a folder is part of the name.
            format!("{}/", part(100)),
            format!("/{}", part(100)),
        ] {
            assert_eq!(split_name(name.as_bytes()), None, "{name}");
        }
    }

    #[test]
    fn characters_are_not_cut() {
        assert_eq!(cut("한글".as_bytes(), 6), "한글".as_bytes());
        assert_eq!(cut("한글".as_bytes(), 5), "한".as_bytes());
        assert_eq!(cut("한글".as_bytes(), 2), b"");
        assert_eq!(cut(b"abc", 2), b"ab");
    }
}
