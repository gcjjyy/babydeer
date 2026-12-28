//! A trivial format for tests of the engine.

use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    path::PathBuf,
    sync::Arc,
};

use super::Rng;
use crate::{
    ctx::Ctx,
    engine::Engine,
    entry::{ArchiveInfo, Entry, EntryKind, Metadata},
    error::{Error, ErrorCode, Result},
    format::{
        CipherInfo, Confidence, FormatHandler, FormatInfo, Input, MethodInfo, OpenOptions, Probe,
        WriteCaps,
    },
    output::Output,
    password::{Password, Passwords},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry,
        WriteSummary,
    },
};

/// Magic number of the [`TestBox`] format.
const BOX_MAGIC: &[u8] = b"TESTBOX1";

/// Set in the kind of a record whose data is encrypted.
const BOX_ENCRYPTED: u8 = 0x80;
const BOX_COPY: u8 = 7;
const BOX_COMMENT: u8 = 5;
/// Everything after this record is encrypted, file names included.
const BOX_LOCKED: u8 = 6;

/// A trivial archive format: a sequence of
/// `kind, mode, mtime, crc, name, link target, data`.
///
/// It has passwords and comments, so that everything around them can be tested
/// without a real format. The encryption protects nothing.
#[derive(Debug, Default)]
pub struct TestBox;

static BOX_FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "testbox",
    name: "Test Box",
    extensions: &["tbox"],
    mime_types: &[],
    write: Some(WriteCaps {
        methods: &[MethodInfo {
            id: "store",
            name: "Store",
            levels: false,
        }],
        encryption: &[CipherInfo {
            id: "toy",
            name: "Toy",
            weak: true,
        }],
        encrypt_names: true,
        comment: true,
        edit: true,
        volumes: true,
        symlinks: true,
        hardlinks: true,
        ..WriteCaps::NONE
    }),
}];

impl TestBox {
    pub fn engine() -> Engine {
        Engine::new(vec![Arc::new(TestBox)])
    }

    /// Build an archive in memory from arbitrary, possibly hostile, entries.
    pub fn build(entries: &[(&str, EntryKind, &[u8])]) -> Vec<u8> {
        let mut out = BOX_MAGIC.to_vec();
        for (path, kind, data) in entries {
            let meta = Metadata {
                kind: kind.clone(),
                modified: Some("2020-01-02T03:04:05Z".parse().unwrap()),
                unix_mode: Some(0o644),
                ..Metadata::default()
            };
            box_record(&mut out, path, &meta, data);
        }
        out
    }
}

fn box_record(out: &mut Vec<u8>, path: &str, meta: &Metadata, data: &[u8]) {
    let (kind, target) = match &meta.kind {
        EntryKind::File => (0u8, ""),
        EntryKind::Directory => (1, ""),
        EntryKind::Symlink { target } => (2, target.as_str()),
        EntryKind::Hardlink { target } => (3, target.as_str()),
        EntryKind::Special => (4, ""),
        EntryKind::Copy { target } => (BOX_COPY, target.as_str()),
    };
    let record = BoxRecord {
        kind,
        crc: crc32fast::hash(data),
        data,
    };
    record.write(out, path, target, meta);
}

struct BoxRecord<'a> {
    kind: u8,
    /// Of the plain data.
    crc: u32,
    data: &'a [u8],
}

impl BoxRecord<'_> {
    fn write(&self, out: &mut Vec<u8>, path: &str, target: &str, meta: &Metadata) {
        out.push(self.kind);
        out.extend(meta.unix_mode.unwrap_or(0o644).to_le_bytes());
        out.extend(meta.modified.map_or(0, |t| t.as_second()).to_le_bytes());
        out.extend(self.crc.to_le_bytes());
        for part in [path.as_bytes(), target.as_bytes(), self.data] {
            out.extend((part.len() as u32).to_le_bytes());
            out.extend_from_slice(part);
        }
    }
}

/// The "cipher": a four byte check value followed by data mixed with noise.
struct BoxKey(u32);

impl BoxKey {
    const CHECK_LEN: usize = 4;

    fn new(password: &Password) -> Self {
        BoxKey(crc32fast::hash(password.as_bytes()))
    }

    fn check(&self) -> [u8; Self::CHECK_LEN] {
        (!self.0).to_le_bytes()
    }

    /// Accept the password if it belongs to this check value.
    fn try_password(password: &Password, check: &[u8]) -> Option<Self> {
        let key = Self::new(password);
        (key.check() == check).then_some(key)
    }

    /// Encrypts and decrypts data that starts at `position` of the stream.
    fn apply(&self, position: u64, data: &mut [u8]) {
        for (position, byte) in (position..).zip(data) {
            let block = Rng(u64::from(self.0) << 32 | (position / 8)).next_u64();
            *byte ^= block.to_le_bytes()[(position % 8) as usize];
        }
    }
}

/// Data of an entry on its way into another test box.
struct BoxRaw {
    encrypted: bool,
    crc: u32,
    data: SharedSource,
}

#[derive(Clone)]
struct BoxReader {
    source: SharedSource,
    path: Option<PathBuf>,
    passwords: Arc<Passwords>,
    info: ArchiveInfo,
    /// Where the records begin.
    start: u64,
    /// These two can be long, so all forks share them.
    entries: Arc<Vec<Entry>>,
    places: Arc<Vec<BoxPlace>>,
    /// `false` until everything has been read once, if listing was deferred.
    listed: bool,
}

/// Where the data of an entry is.
#[derive(Clone)]
struct BoxPlace {
    offset: u64,
    /// Whether the data itself is encrypted, as opposed to the whole archive.
    encrypted: bool,
}

impl BoxReader {
    /// List the entries and pass each one to `found`.
    fn parse(
        &mut self,
        ctx: &Ctx,
        mut found: impl FnMut(&Self, &Entry) -> Result<()>,
    ) -> Result<()> {
        // An earlier attempt may have been cancelled halfway.
        self.entries = Arc::default();
        self.places = Arc::default();
        let mut pos = self.start;
        while pos < self.source.size() {
            ctx.check_cancelled()?;
            let known = self.entries.len();
            pos = self.record(pos)?;
            ctx.set_input_done(pos);
            if let Some(entry) = self.entries.get(known) {
                ctx.limits().check_entries(known as u64 + 1)?;
                found(self, entry)?;
            }
        }
        self.listed = true;
        Ok(())
    }

    /// Read the record at `pos` and return the position of the next one.
    fn record(&mut self, mut pos: u64) -> Result<u64> {
        let source = Arc::clone(&self.source);
        let head = source.read_vec_at(pos, 17)?;
        pos += 17;
        let u32_at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let mut texts = Vec::new();
        for _ in 0..2 {
            let len = u32_at(&source.read_vec_at(pos, 4)?, 0) as usize;
            texts.push(String::from_utf8_lossy(&source.read_vec_at(pos + 4, len)?).into_owned());
            pos += 4 + len as u64;
        }
        let stored = u64::from(u32_at(&source.read_vec_at(pos, 4)?, 0));
        pos += 4;
        source.slice(pos, stored)?;
        let encrypted = head[0] & BOX_ENCRYPTED != 0;
        let kind = head[0] & !BOX_ENCRYPTED;
        if kind == BOX_COMMENT {
            let text = source.read_vec_at(pos, stored as usize)?;
            self.info.comment = Some(String::from_utf8_lossy(&text).into_owned());
            return Ok(pos + stored);
        }
        if kind == BOX_LOCKED && !self.info.names_encrypted {
            return self.unlock_all(pos, stored);
        }
        let check_len = if encrypted { BoxKey::CHECK_LEN } else { 0 } as u64;
        let size = stored
            .checked_sub(check_len)
            .ok_or_else(|| Error::corrupt("encrypted data without a header"))?;
        let target = texts.pop().unwrap();
        let seconds = i64::from_le_bytes(head[5..13].try_into().unwrap());
        Arc::make_mut(&mut self.places).push(BoxPlace {
            offset: pos,
            encrypted,
        });
        self.info.encrypted |= encrypted;
        let index = self.entries.len();
        Arc::make_mut(&mut self.entries).push(Entry {
            index,
            path: texts.pop().unwrap(),
            meta: Metadata {
                kind: match kind {
                    0 => EntryKind::File,
                    1 => EntryKind::Directory,
                    2 => EntryKind::Symlink { target },
                    3 => EntryKind::Hardlink { target },
                    BOX_COPY => EntryKind::Copy { target },
                    _ => EntryKind::Special,
                },
                modified: crate::time::from_unix(seconds),
                unix_mode: Some(u32_at(&head, 1)),
                ..Metadata::default()
            },
            size: Some(size),
            packed_size: Some(stored),
            crc32: Some(u32_at(&head, 13)),
            method: Some("Store".into()),
            encrypted: encrypted || self.info.names_encrypted,
            ..Entry::default()
        });
        Ok(pos + stored)
    }

    /// Replace the source by its decrypted remainder.
    fn unlock_all(&mut self, pos: u64, len: u64) -> Result<u64> {
        let check = self.source.read_vec_at(pos, len as usize)?;
        let path = self.path.clone();
        let key = self.passwords.unlock(path.as_deref(), None, |p| {
            Ok(BoxKey::try_password(p, &check))
        })?;
        let start = pos + len;
        let mut rest = self
            .source
            .read_vec_at(start, (self.source.size() - start) as usize)?;
        key.apply(0, &mut rest);
        self.source = Arc::new(rest);
        self.start = 0;
        self.info.encrypted = true;
        self.info.names_encrypted = true;
        Ok(self.start)
    }

    fn data(&self, entry: &Entry) -> Result<Box<dyn Read + '_>> {
        let BoxPlace { offset, encrypted } = self.places[entry.index];
        let size = entry.size.unwrap_or(0);
        let data: Box<dyn Read> = if encrypted {
            let check = self.source.read_vec_at(offset, BoxKey::CHECK_LEN)?;
            let key = self
                .passwords
                .unlock(self.path.as_deref(), Some(&entry.path), |p| {
                    Ok(BoxKey::try_password(p, &check))
                })?;
            let start = offset + BoxKey::CHECK_LEN as u64;
            let mut data = self.source.read_vec_at(start, size as usize)?;
            key.apply(0, &mut data);
            Box::new(io::Cursor::new(data))
        } else {
            Box::new(self.source.cursor_at(offset, size))
        };
        Ok(Box::new(VerifyingReader::new(
            data,
            entry.size,
            entry.crc32,
        )))
    }
}

impl FormatHandler for TestBox {
    fn formats(&self) -> &'static [FormatInfo] {
        &BOX_FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        probe
            .starts_with(BOX_MAGIC)
            .then_some((&BOX_FORMATS[0], Confidence::STRONG))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[BOX_MAGIC]
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let mut reader = BoxReader {
            source: input.source,
            path: input.path,
            passwords: Arc::clone(&options.passwords),
            info: ArchiveInfo::default(),
            start: BOX_MAGIC.len() as u64,
            entries: Arc::default(),
            places: Arc::default(),
            listed: false,
        };
        if options.defer_listing && !options.lenient {
            // Whether passwords are needed has to be known at once.
            let mut listed = reader.clone();
            return match listed.parse(ctx, |_, _| Ok(())) {
                Ok(()) if listed.info.encrypted => Ok(Box::new(listed)),
                Err(e) if e.code() == ErrorCode::PasswordRequired => Err(e),
                Err(e) if e.code() == ErrorCode::WrongPassword => Err(e),
                // Other problems with the list come up when it is asked for.
                _ => Ok(Box::new(reader)),
            };
        }
        match reader.parse(ctx, |_, _| Ok(())) {
            Err(e) if options.lenient && !reader.entries.is_empty() && !e.is_fatal() => {
                reader.info.damaged = true;
                reader.listed = true;
            }
            result => result?,
        }
        Ok(Box::new(reader))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        let mut writer = BoxWriter {
            output,
            key: options.password.as_ref().map(BoxKey::new),
            locked_since: None,
            summary: WriteSummary::default(),
        };
        writer.write(BOX_MAGIC)?;
        if options.encrypt_names
            && let Some(key) = &writer.key
        {
            writer.special(BOX_LOCKED, &key.check())?;
            writer.locked_since = Some(writer.output.position());
        }
        if let Some(comment) = &options.comment {
            writer.special(BOX_COMMENT, comment.as_bytes())?;
        }
        Ok(Box::new(writer))
    }
}

impl ArchiveReader for BoxReader {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn is_listed(&self) -> bool {
        self.listed
    }

    fn list(&mut self, ctx: &Ctx) -> Result<()> {
        if self.listed {
            return Ok(());
        }
        self.parse(ctx, |_, _| Ok(()))
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        if !self.listed {
            assert_eq!(*selection, Selection::All, "the content is not known yet");
            let mut flow = Flow::Continue;
            return self.parse(ctx, |reader, entry| {
                if flow == Flow::Continue {
                    flow = deliver(sink, entry, reader.data(entry))?;
                }
                Ok(())
            });
        }
        for entry in &*self.entries {
            if !selection.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            if deliver(sink, entry, self.data(entry))? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(self.clone()))
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        let mut rest = BTreeSet::new();
        for entry in &*self.entries {
            if !keep.contains(entry.index) {
                continue;
            }
            // Only files, so that both ways of copying get tested.
            if !entry.is_file() {
                rest.insert(entry.index);
                continue;
            }
            ctx.check_cancelled()?;
            let stored = entry.packed_size.unwrap_or(0);
            let place = &self.places[entry.index];
            let raw = RawEntry {
                format: "testbox",
                size: entry.size,
                payload: Box::new(BoxRaw {
                    encrypted: place.encrypted,
                    crc: entry.crc32.unwrap_or(0),
                    // A slice, not the bytes: the writer reads them when it
                    // needs them.
                    data: self.source.slice(place.offset, stored)?,
                }),
            };
            sink(entry, raw)?;
        }
        Ok(Selection::Indices(rest))
    }
}

struct BoxWriter {
    output: Output,
    key: Option<BoxKey>,
    /// Where the encryption of everything begins, if it does.
    locked_since: Option<u64>,
    summary: WriteSummary,
}

impl BoxWriter {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        match (self.locked_since, &self.key) {
            (Some(start), Some(key)) => {
                let mut data = data.to_vec();
                key.apply(self.output.position() - start, &mut data);
                self.output.write_all(&data)?;
            }
            _ => self.output.write_all(data)?,
        }
        Ok(())
    }

    /// A record that is not an entry.
    fn special(&mut self, kind: u8, data: &[u8]) -> Result<()> {
        let mut out = Vec::new();
        BoxRecord { kind, crc: 0, data }.write(&mut out, "", "", &Metadata::default());
        self.write(&out)
    }
}

impl ArchiveWriter for BoxWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry {
            path,
            meta,
            mut data,
        } = entry;
        let mut record = Vec::new();
        let mut content = Vec::new();
        if let EntryData::Raw(raw) = data {
            let size = raw.size.unwrap_or(0);
            let raw = raw
                .payload
                .downcast::<BoxRaw>()
                .map_err(|_| Error::internal("foreign raw entry"))?;
            ProgressReader::scaled(raw.data.cursor(), ctx, raw.data.size(), size)
                .read_to_end(&mut content)?;
            let kind = if raw.encrypted { BOX_ENCRYPTED } else { 0 };
            BoxRecord {
                kind,
                crc: raw.crc,
                data: &content,
            }
            .write(&mut record, &path, "", &meta);
            self.summary.entries += 1;
            self.summary.input_bytes += size;
            self.write(&record)?;
            ctx.finish_entry(&path, Ok(()));
            return Ok(());
        }

        let mut reader = ProgressReader::new(data.open()?, ctx);
        if let Err(e) = reader.read_to_end(&mut content) {
            // Nothing has been written yet, so the entry is simply left out.
            let failure = reader.take_failure().ok_or(e)?;
            ctx.finish_entry(&path, Err(&failure));
            let failure = InputFailure::new(path, &failure);
            self.summary.failures.push(failure);
            return Ok(());
        }
        self.summary.entries += 1;
        self.summary.input_bytes += content.len() as u64;
        match &self.key {
            Some(key) if self.locked_since.is_none() && meta.kind.is_file() => {
                let crc = crc32fast::hash(&content);
                key.apply(0, &mut content);
                let mut data = key.check().to_vec();
                data.append(&mut content);
                BoxRecord {
                    kind: BOX_ENCRYPTED,
                    crc,
                    data: &data,
                }
                .write(&mut record, &path, "", &meta);
            }
            _ => box_record(&mut record, &path, &meta, &content),
        }
        self.write(&record)?;
        ctx.finish_entry(&path, Ok(()));
        Ok(())
    }

    fn finish(mut self: Box<Self>, _ctx: &Ctx) -> Result<WriteSummary> {
        self.summary.output_bytes = self.output.len();
        self.summary.files = self.output.commit()?;
        Ok(self.summary)
    }
}
