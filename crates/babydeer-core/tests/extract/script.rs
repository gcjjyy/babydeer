//! An archive that exists only in memory and behaves as badly as a test wants.

use std::{
    collections::BTreeSet,
    io::{self, Read},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use babydeer_core::{
    Ctx, Engine, Entry, EntryKind, Error, Metadata, Result,
    engine::Archive,
    entry::ArchiveInfo,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::{ArchiveReader, EntrySink, Flow, Selection, deliver},
};

/// Told the position before every piece of data an entry delivers.
type Hook = Arc<dyn Fn(u64) + Send + Sync>;

#[derive(Clone)]
enum End {
    Good,
    Error(Error),
    Panic,
}

/// An entry and what happens when it is read.
#[derive(Clone)]
pub struct Item {
    entry: Entry,
    data: Arc<Vec<u8>>,
    end: End,
    hook: Option<Hook>,
    block: Option<usize>,
    memory: u64,
}

fn item(path: &str, kind: EntryKind, data: Vec<u8>) -> Item {
    Item {
        entry: Entry {
            path: path.into(),
            size: Some(data.len() as u64),
            meta: Metadata {
                kind,
                ..Metadata::default()
            },
            ..Entry::default()
        },
        data: Arc::new(data),
        end: End::Good,
        hook: None,
        block: None,
        memory: 0,
    }
}

pub fn file(path: &str, content: impl Into<Vec<u8>>) -> Item {
    item(path, EntryKind::File, content.into())
}

pub fn dir(path: &str) -> Item {
    item(path, EntryKind::Directory, Vec::new())
}

pub fn symlink(path: &str, target: &str) -> Item {
    let target = target.into();
    item(path, EntryKind::Symlink { target }, Vec::new())
}

pub fn hardlink(path: &str, target: &str) -> Item {
    let target = target.into();
    item(path, EntryKind::Hardlink { target }, Vec::new())
}

#[cfg(unix)]
pub fn copy(path: &str, target: &str) -> Item {
    let target = target.into();
    item(path, EntryKind::Copy { target }, Vec::new())
}

impl Item {
    pub fn mode(mut self, mode: u32) -> Self {
        self.entry.meta.unix_mode = Some(mode);
        self
    }

    #[cfg(windows)]
    pub fn attributes(mut self, attributes: u32) -> Self {
        self.entry.meta.dos_attributes = Some(attributes);
        self
    }

    pub fn modified(mut self, time: &str) -> Self {
        self.entry.meta.modified = Some(time.parse().unwrap());
        self
    }

    /// Claim another size than the data has.
    pub fn claims(mut self, size: Option<u64>) -> Self {
        self.entry.size = size;
        self
    }

    /// All data arrives, then an error.
    pub fn fails(mut self, error: Error) -> Self {
        self.end = End::Error(error);
        self
    }

    /// The decoder panics after the data.
    pub fn panics(mut self) -> Self {
        self.end = End::Panic;
        self
    }

    pub fn while_reading(mut self, hook: impl Fn(u64) + Send + Sync + 'static) -> Self {
        self.hook = Some(Arc::new(hook));
        self
    }

    pub fn in_block(mut self, block: usize) -> Self {
        self.block = Some(block);
        self
    }

    #[cfg(unix)]
    pub fn entry(&self) -> &Entry {
        &self.entry
    }

    /// The decoder asks for so many bytes.
    pub fn needs(mut self, memory: u64) -> Self {
        self.memory = memory;
        self
    }
}

/// What readers of the archive were asked to do.
#[derive(Default)]
pub struct Log {
    /// How often `read_entries` was called.
    pub passes: AtomicUsize,
    /// Threads each of these calls was told to use.
    pub threads: Mutex<Vec<usize>>,
    /// Every block decoded, once per call that needed it.
    pub blocks: Mutex<Vec<usize>>,
    /// Bytes that all decoders have at the moment, and the most they had.
    memory: AtomicU64,
    pub most_memory: AtomicU64,
}

#[derive(Clone, Default)]
pub struct Script {
    items: Vec<Item>,
    streaming: bool,
    /// How many further readers there can be.
    forks: Option<usize>,
    breaks: Option<(usize, Error)>,
    gives_up: bool,
    pub log: Arc<Log>,
}

impl Script {
    pub fn new(items: impl IntoIterator<Item = Item>) -> Self {
        let mut items: Vec<Item> = items.into_iter().collect();
        for (index, item) in items.iter_mut().enumerate() {
            item.entry.index = index;
        }
        Script {
            items,
            ..Script::default()
        }
    }

    /// The content becomes known only by reading everything.
    pub fn streaming(mut self) -> Self {
        self.streaming = true;
        self
    }

    pub fn forks(mut self, count: usize) -> Self {
        self.forks = Some(count);
        self
    }

    /// The archive is unusable from entry number `at` on.
    pub fn breaks(mut self, at: usize, error: Error) -> Self {
        self.breaks = Some((at, error));
        self
    }

    /// Reading ends if a decoder does not get its memory.
    pub fn gives_up_without_memory(mut self) -> Self {
        self.gives_up = true;
        self
    }

    pub fn open(&self) -> Archive {
        let options = OpenOptions {
            defer_listing: self.streaming,
            ..OpenOptions::default()
        };
        let input = Input::from_source(Arc::new(Vec::new()), "sample.script");
        Engine::new(vec![Arc::new(Handler(self.clone()))])
            .open_input(input, &options, &Ctx::default())
            .unwrap()
    }
}

pub fn archive(items: impl IntoIterator<Item = Item>) -> Archive {
    Script::new(items).open()
}

struct Handler(Script);

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "script",
    name: "Script",
    extensions: &["script"],
    mime_types: &[],
    write: None,
}];

impl FormatHandler for Handler {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, _probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        Some((&FORMATS[0], Confidence::STRONG))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        _input: Input,
        _options: &OpenOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let all = self.0.items.iter().map(|i| i.entry.clone());
        Ok(Box::new(Reader {
            entries: if self.0.streaming {
                Vec::new()
            } else {
                all.collect()
            },
            listed: !self.0.streaming,
            forks: Arc::new(AtomicUsize::new(self.0.forks.unwrap_or(usize::MAX))),
            script: self.0.clone(),
        }))
    }
}

struct Reader {
    script: Script,
    entries: Vec<Entry>,
    listed: bool,
    forks: Arc<AtomicUsize>,
}

impl ArchiveReader for Reader {
    fn info(&self) -> &ArchiveInfo {
        static INFO: std::sync::LazyLock<ArchiveInfo> = std::sync::LazyLock::new(Default::default);
        &INFO
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn is_listed(&self) -> bool {
        self.listed
    }

    fn list(&mut self, _ctx: &Ctx) -> Result<()> {
        self.entries = self.script.items.iter().map(|i| i.entry.clone()).collect();
        self.listed = true;
        Ok(())
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let log = &self.script.log;
        log.passes.fetch_add(1, Ordering::Relaxed);
        log.threads.lock().unwrap().push(ctx.threads());
        assert!(self.listed || *selection == Selection::All);
        let mut blocks = BTreeSet::new();
        let mut result = Ok(());
        let mut flow = Flow::Continue;
        for (index, item) in self.script.items.iter().enumerate() {
            if let Some((at, error)) = &self.script.breaks
                && *at == index
            {
                result = Err(error.clone());
                break;
            }
            if !self.listed {
                self.entries.push(item.entry.clone());
            }
            if flow == Flow::Stop || !selection.contains(index) {
                continue;
            }
            blocks.insert(item.block.unwrap_or(index));
            let allowed = ctx.limits().check_decoder_memory(item.memory);
            if let Err(e) = &allowed
                && self.script.gives_up
            {
                result = Err(e.clone());
                break;
            }
            let data = allowed.map(|()| Box::new(Data::new(item, log)) as Box<dyn Read>);
            flow = match deliver(sink, &item.entry, data) {
                Ok(flow) => flow,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            };
        }
        log.blocks.lock().unwrap().extend(blocks);
        self.listed |= result.is_ok();
        result
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        self.forks
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .ok()?;
        Some(Box::new(Reader {
            script: self.script.clone(),
            entries: self.entries.clone(),
            listed: self.listed,
            forks: Arc::clone(&self.forks),
        }))
    }

    fn block(&self, index: usize) -> usize {
        self.script.items[index].block.unwrap_or(index)
    }
}

struct Data {
    item: Item,
    position: usize,
    log: Arc<Log>,
}

impl Data {
    fn new(item: &Item, log: &Arc<Log>) -> Self {
        let used = log.memory.fetch_add(item.memory, Ordering::Relaxed) + item.memory;
        log.most_memory.fetch_max(used, Ordering::Relaxed);
        Data {
            item: item.clone(),
            position: 0,
            log: Arc::clone(log),
        }
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        self.log
            .memory
            .fetch_sub(self.item.memory, Ordering::Relaxed);
    }
}

impl Read for Data {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(hook) = &self.item.hook {
            hook(self.position as u64);
        }
        let rest = &self.item.data[self.position..];
        // Small pieces, so that a lot can happen in the middle of a file.
        let n = rest.len().min(buf.len()).min(64 * 1024);
        buf[..n].copy_from_slice(&rest[..n]);
        self.position += n;
        if n == 0 && !buf.is_empty() {
            match &self.item.end {
                End::Good => {}
                End::Error(e) => return Err(e.clone().into()),
                End::Panic => panic!("the decoder of the test gives up"),
            }
        }
        Ok(n)
    }
}
