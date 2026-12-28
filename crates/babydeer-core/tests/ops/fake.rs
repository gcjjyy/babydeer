//! A format that does what a test tells it to, for situations that cannot be
//! brought about with a real archive.

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use babydeer_core::{
    Ctx, Engine, Entry, EntryKind, Error, ErrorCode, Metadata, Result,
    engine::Archive,
    entry::ArchiveInfo,
    format::{
        CipherInfo, Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe, WriteCaps,
    },
    output::Output,
    password::Passwords,
    reader::{ArchiveReader, EntrySink, Flow, Selection, deliver},
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry,
        WriteSummary,
    },
};

pub const MAGIC: &[u8] = b"FAKE";
/// The password of encrypted entries.
pub const SECRET: &str = "right";
/// The writer claims that input with this content could not be read.
pub const UNREADABLE: &[u8] = b"unreadable";

type Content = Arc<dyn Fn(usize) -> Box<dyn Read> + Send + Sync>;
type Hook = Arc<dyn Fn(&str) + Send + Sync>;

/// What every file of the format contains, and what its writer can do.
#[derive(Clone)]
pub struct Fake {
    pub caps: WriteCaps,
    pub info: ArchiveInfo,
    pub entries: Vec<Entry>,
    /// The data of an entry.
    pub content: Content,
    /// Compressed data can be taken over.
    pub raw: bool,
    /// So many entries share a block.
    pub block_len: usize,
    /// The reader does not deliver this entry, contrary to its duty.
    pub forgets: Option<usize>,
    /// The reader fails after this entry.
    pub fails_after: Option<usize>,
    /// The writer reads as many bytes as announced and not one more.
    pub reads_exactly: bool,
    /// Called with the name of an entry when the writer knows its size and is
    /// about to read it.
    pub before_reading: Hook,
    pub log: Arc<Log>,
}

/// What the format was asked to do.
#[derive(Default)]
pub struct Log {
    pub created: Mutex<Vec<CreateOptions>>,
    pub written: Mutex<Vec<Written>>,
    pub payloads: Arc<Payloads>,
    /// How many threads it was allowed to use for an entry.
    pub threads: Mutex<BTreeMap<usize, usize>>,
}

/// Compressed data waiting to be written.
#[derive(Default)]
pub struct Payloads {
    now: AtomicUsize,
    pub most: AtomicUsize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: String,
    pub meta: Metadata,
    pub data: Data,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Data {
    /// Taken over from the entry with this index.
    Raw(usize),
    /// What was read, and the size that was announced.
    Plain(Vec<u8>, Option<u64>),
}

impl Fake {
    pub fn new(entries: &[(&str, EntryKind, &[u8])]) -> Self {
        let contents: Vec<Vec<u8>> = entries.iter().map(|(_, _, data)| data.to_vec()).collect();
        let entries = entries.iter().enumerate();
        Fake {
            caps: WriteCaps {
                edit: true,
                encryption: &[CipherInfo {
                    id: "toy",
                    name: "Toy",
                    weak: true,
                }],
                ..WriteCaps::NONE
            },
            info: ArchiveInfo::default(),
            entries: entries
                .map(|(index, (path, kind, data))| Entry {
                    index,
                    path: (*path).to_owned(),
                    meta: Metadata {
                        kind: kind.clone(),
                        ..Metadata::default()
                    },
                    size: Some(data.len() as u64),
                    ..Entry::default()
                })
                .collect(),
            content: Arc::new(move |i| Box::new(std::io::Cursor::new(contents[i].clone()))),
            raw: false,
            block_len: 1,
            forgets: None,
            fails_after: None,
            reads_exactly: false,
            before_reading: Arc::new(|_| ()),
            log: Arc::default(),
        }
    }

    /// Entries whose data does not matter.
    pub fn with_sizes(sizes: &[u64]) -> Self {
        let mut fake = Fake::new(&[]);
        let entries = sizes.iter().enumerate();
        fake.entries = entries
            .map(|(index, &size)| Entry {
                index,
                path: format!("{index}.bin"),
                size: Some(size),
                ..Entry::default()
            })
            .collect();
        fake.content = Arc::new(|_| Box::new(std::io::empty()));
        fake
    }

    /// Protect all entries with [`SECRET`].
    pub fn encrypted(mut self) -> Self {
        self.info.encrypted = true;
        for entry in &mut self.entries {
            entry.encrypted = true;
        }
        self
    }

    pub fn engine(&self) -> Engine {
        Engine::new(vec![self.handler()])
    }

    pub fn handler(&self) -> Arc<dyn FormatHandler> {
        let format = FormatInfo {
            id: "fake",
            name: "Fake",
            extensions: &["fake"],
            mime_types: &[],
            write: Some(self.caps),
        };
        Arc::new(Handler {
            formats: Box::leak(Box::new([format])),
            fake: self.clone(),
        })
    }

    /// Open an archive of this format that exists in memory only.
    pub fn open(&self) -> Archive {
        let input = Input::from_source(Arc::new(MAGIC.to_vec()), "x.fake");
        let archive = self
            .engine()
            .open_input(input, &OpenOptions::default(), &Ctx::default());
        archive.unwrap()
    }

    pub fn written(&self) -> Vec<Written> {
        self.log.written.lock().unwrap().clone()
    }

    /// Names and contents that have arrived at the writer.
    pub fn written_text(&self) -> Vec<(String, String)> {
        let written = self.written().into_iter();
        written
            .map(|w| match w.data {
                Data::Raw(index) => (w.path, format!("raw {index}")),
                Data::Plain(data, _) => (w.path, String::from_utf8(data).unwrap()),
            })
            .collect()
    }

    /// The options of the only archive that was created.
    pub fn options(&self) -> CreateOptions {
        let created = self.log.created.lock().unwrap();
        assert_eq!(created.len(), 1, "archives created");
        created[0].clone()
    }
}

struct Handler {
    formats: &'static [FormatInfo; 1],
    fake: Fake,
}

impl FormatHandler for Handler {
    fn formats(&self) -> &'static [FormatInfo] {
        self.formats
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let found = probe.starts_with(MAGIC);
        found.then_some((&self.formats[0], Confidence::STRONG))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        _input: Input,
        options: &OpenOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        Ok(Box::new(Reader {
            fake: self.fake.clone(),
            passwords: Arc::clone(&options.passwords),
        }))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        mut output: Output,
        options: &CreateOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        output.write_all(MAGIC)?;
        output.write_all(b" written")?;
        self.fake.log.created.lock().unwrap().push(options.clone());
        Ok(Box::new(Writer {
            output,
            fake: self.fake.clone(),
            summary: WriteSummary::default(),
        }))
    }
}

struct Reader {
    fake: Fake,
    passwords: Arc<Passwords>,
}

struct Payload {
    index: usize,
    count: Arc<Payloads>,
}

impl Payload {
    fn new(index: usize, count: &Arc<Payloads>) -> Self {
        let now = count.now.fetch_add(1, Ordering::Relaxed) + 1;
        count.most.fetch_max(now, Ordering::Relaxed);
        Payload {
            index,
            count: Arc::clone(count),
        }
    }
}

impl Drop for Payload {
    fn drop(&mut self) {
        self.count.now.fetch_sub(1, Ordering::Relaxed);
    }
}

impl ArchiveReader for Reader {
    fn info(&self) -> &ArchiveInfo {
        &self.fake.info
    }

    fn entries(&self) -> &[Entry] {
        &self.fake.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        for entry in &self.fake.entries {
            if !selection.contains(entry.index) || self.fake.forgets == Some(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            let mut threads = self.fake.log.threads.lock().unwrap();
            threads.insert(entry.index, ctx.threads());
            drop(threads);
            let open = || {
                if entry.encrypted {
                    self.passwords.unlock(None, Some(&entry.path), |p| {
                        Ok((p.as_str() == SECRET).then_some(()))
                    })?;
                }
                Ok((self.fake.content)(entry.index))
            };
            if deliver(sink, entry, open())? == Flow::Stop {
                break;
            }
            if self.fake.fails_after == Some(entry.index) {
                return Err(Error::corrupt("the end is missing"));
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(Reader {
            fake: self.fake.clone(),
            passwords: Arc::clone(&self.passwords),
        }))
    }

    fn block(&self, index: usize) -> usize {
        index / self.fake.block_len
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        _ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        if !self.fake.raw {
            return Ok(keep.clone());
        }
        for entry in &self.fake.entries {
            if keep.contains(entry.index) {
                let raw = RawEntry {
                    format: "fake",
                    size: entry.size,
                    payload: Box::new(Payload::new(entry.index, &self.fake.log.payloads)),
                };
                sink(entry, raw)?;
            }
        }
        Ok(Selection::from_iter([]))
    }
}

struct Writer {
    output: Output,
    fake: Fake,
    summary: WriteSummary,
}

impl Writer {
    fn read(&self, path: &str, data: &mut EntryData<'_>, ctx: &Ctx) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let size;
        let reader: Box<dyn Read> = if self.fake.reads_exactly {
            let (exact, reader) = data.sized(ctx)?;
            size = exact;
            reader
        } else {
            size = u64::MAX;
            data.open()?
        };
        (self.fake.before_reading)(path);
        ProgressReader::new(reader, ctx)
            .take(size)
            .read_to_end(&mut out)?;
        if out == UNREADABLE {
            return Err(Error::new(ErrorCode::Io, "bad sector"));
        }
        Ok(out)
    }
}

impl ArchiveWriter for Writer {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry { path, meta, data } = entry;
        let data = match data {
            EntryData::Raw(raw) => {
                ctx.advance(raw.size.unwrap_or(0));
                Data::Raw(raw.payload.downcast::<Payload>().unwrap().index)
            }
            mut data => {
                let size = data.size_hint();
                match self.read(&path, &mut data, ctx) {
                    Ok(content) => Data::Plain(content, size),
                    Err(e) if e.is_cancelled() => return Err(e),
                    Err(e) => {
                        ctx.finish_entry(&path, Err(&e));
                        self.summary.failures.push(InputFailure::new(path, &e));
                        return Ok(());
                    }
                }
            }
        };
        ctx.finish_entry(&path, Ok(()));
        self.summary.entries += 1;
        let mut written = self.fake.log.written.lock().unwrap();
        written.push(Written { path, meta, data });
        Ok(())
    }

    fn finish(mut self: Box<Self>, _ctx: &Ctx) -> Result<WriteSummary> {
        self.summary.output_bytes = self.output.len();
        self.summary.files = self.output.commit()?;
        Ok(self.summary)
    }
}
