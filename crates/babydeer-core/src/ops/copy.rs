//! Copying entries from one archive into another.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::{self, Read},
};

use crate::{
    ctx::{Ctx, OutputMeter},
    engine::Archive,
    entry::{Entry, EntryKind, Metadata},
    error::{Error, Result, ResultExt},
    reader::{Flow, MeteredReader, Selection, classify},
    source::SourceExt,
    writer::{ArchiveWriter, EntryData, NewEntry, spool},
};

/// Which entries to copy, and what becomes of them.
pub(super) struct Transfer {
    /// The entries to read and their new names.
    entries: BTreeMap<usize, NewFile>,
    /// More files with the same content, by the entry that has it.
    copies: HashMap<usize, Vec<NewFile>>,
    /// Hard links that stay links, with the entry that has the data.
    links: HashMap<usize, usize>,
}

struct NewFile {
    path: String,
    /// `None` takes those of the entry that has the content.
    meta: Option<Metadata>,
}

impl Transfer {
    /// `names` has the new names of all entries to take over.
    ///
    /// Hard links and copies need the content of another entry. If that one is
    /// not taken over, its content is stored under the name of a link. Without
    /// `hardlinks`, every link becomes a file with its own copy of the content.
    pub fn new(source: &Archive, names: BTreeMap<usize, String>, hardlinks: bool) -> Self {
        let mut transfer = Transfer {
            entries: names
                .into_iter()
                .map(|(index, path)| (index, NewFile { path, meta: None }))
                .collect(),
            copies: HashMap::new(),
            links: HashMap::new(),
        };
        let entries = &mut transfer.entries;
        let kind_of = |index: usize| &source.entries()[index].meta.kind;
        let mut links: Vec<(bool, usize, usize)> = source
            .link_targets()
            .into_iter()
            .filter(|(link, _)| entries.contains_key(link))
            .map(|(link, data)| {
                let is_copy = matches!(kind_of(link), EntryKind::Copy { .. });
                (is_copy, link, data)
            })
            .collect();
        // Links come before copies, so that content without a name of its own
        // gets that of a link: a copy is not the same file.
        links.sort_unstable();
        for (is_copy, link, data) in links {
            let has_name = entries.contains_key(&data);
            if has_name && hardlinks && !is_copy {
                transfer.links.insert(link, data);
                continue;
            }
            let Some(mut file) = entries.remove(&link) else {
                continue;
            };
            file.meta = is_copy.then(|| Metadata {
                kind: EntryKind::File,
                ..source.entries()[link].meta.clone()
            });
            if has_name {
                transfer.copies.entry(data).or_default().push(file);
            } else {
                entries.insert(data, file);
            }
        }
        transfer
    }

    /// Number of entries the new archive will get.
    pub fn len(&self) -> usize {
        let copies: usize = self.copies.values().map(Vec::len).sum();
        self.entries.len() + copies
    }

    /// Unpacked size of all entries, `None` if it is not known.
    pub fn bytes(&self, source: &Archive) -> Option<u64> {
        self.bytes_of(self.sources(source))
    }

    fn bytes_of<'a>(&self, entries: impl IntoIterator<Item = &'a Entry>) -> Option<u64> {
        entries.into_iter().try_fold(0u64, |sum, entry| {
            let size = if entry.is_file() { entry.size? } else { 0 };
            let names = 1 + self.copies.get(&entry.index).map_or(0, Vec::len) as u64;
            Some(sum.saturating_add(size.saturating_mul(names)))
        })
    }

    /// The space that the entries in `raw`, which stay in compressed form, take up
    /// in the new archive.
    pub fn packed(&self, source: &Archive, raw: &Selection) -> u64 {
        let raw = self.sources(source).filter(|e| raw.contains(e.index));
        let sizes = raw.filter_map(|e| e.packed_size);
        // An archive can claim anything.
        sizes.fold(0, u64::saturating_add).min(source.packed_size())
    }

    /// The entries that have to be read.
    pub fn sources<'a>(&'a self, source: &'a Archive) -> impl Iterator<Item = &'a Entry> {
        let entries = source.entries();
        self.entries.keys().filter_map(|&index| entries.get(index))
    }

    /// Those of the `suitable` entries that can be taken over in compressed form,
    /// as far as the engine is concerned.
    pub fn raw(&self, source: &Archive, suitable: impl Fn(&Entry) -> bool) -> Selection {
        // Among several entries with the same name the last one counts. Those
        // that have to be decoded come last, which might change the order.
        let mut uses: HashMap<&str, usize> = HashMap::new();
        for file in self.entries.values() {
            *uses.entry(&file.path).or_default() += 1;
        }
        self.sources(source)
            .filter(|entry| {
                uses[&*self.entries[&entry.index].path] == 1
                    && !self.copies.contains_key(&entry.index)
                    && suitable(entry)
            })
            .map(|entry| entry.index)
            .collect()
    }

    /// Whether encrypted data has to be decoded although the entries in `raw`
    /// may be taken over as they are.
    pub fn decrypts(&self, source: &mut Archive, raw: &Selection, ctx: &Ctx) -> Result<bool> {
        let rest = source
            .reader
            .read_raw(raw, &ctx.quiet_child(), &mut |_, _| Ok(()))?;
        let decoded = |e: &Entry| !raw.contains(e.index) || rest.contains(e.index);
        Ok(self
            .sources(source)
            .any(|e| e.encrypted && e.is_file() && decoded(e)))
    }

    /// Write everything to a new archive. `before` is told the index of each entry when
    /// it is about to be written, and may write something else first.
    pub fn run(
        &self,
        source: &mut Archive,
        raw: &Selection,
        writer: &mut dyn ArchiveWriter,
        before: &mut dyn FnMut(usize, &mut dyn ArchiveWriter) -> Result<()>,
        ctx: &Ctx,
    ) -> Result<()> {
        let mut pending: BTreeSet<usize> = self.entries.keys().copied().collect();
        let mut target = Target {
            transfer: self,
            writer,
            before,
            ctx,
            linked: self.links.values().copied().collect(),
            waiting: HashMap::new(),
        };
        if !raw.is_empty() {
            source.reader.read_raw(raw, ctx, &mut |entry, raw| {
                ctx.check_cancelled()?;
                pending.remove(&entry.index);
                target.add(entry, EntryData::Raw(raw))
            })?;
        }
        if !pending.is_empty() {
            let rest = Selection::Indices(pending.clone());
            let announced = self.sources(source).filter(|e| rest.contains(e.index));
            let announced = self.bytes_of(announced);
            let meter = OutputMeter::new(source.packed_size()).expecting(announced);
            meter.check_announced(ctx.limits())?;
            let mut copy = |entry: &Entry, data: &mut dyn Read| {
                pending.remove(&entry.index);
                target.decoded(entry, data, &meter)?;
                // Whatever follows the last entry need not be readable.
                Ok(if pending.is_empty() {
                    Flow::Stop
                } else {
                    Flow::Continue
                })
            };
            let result = source.reader.read_entries(&rest, ctx, &mut copy);
            result.map_err(classify)?;
        }
        match pending.first() {
            None => Ok(()),
            Some(index) => Err(Error::internal("the reader left out an entry")
                .with_entry(&*source.entries()[*index].path)),
        }
    }
}

/// The new archive while it is being filled.
struct Target<'a> {
    transfer: &'a Transfer,
    writer: &'a mut dyn ArchiveWriter,
    before: &'a mut dyn FnMut(usize, &mut dyn ArchiveWriter) -> Result<()>,
    ctx: &'a Ctx,
    /// Entries that hard links refer to and that have not been written yet.
    linked: HashSet<usize>,
    /// Hard links that were read before the entry they refer to. In the new
    /// archive they have to come after it.
    waiting: HashMap<usize, Vec<(String, Metadata)>>,
}

impl Target<'_> {
    /// Add an entry whose data has been unpacked.
    fn decoded(&mut self, entry: &Entry, data: &mut dyn Read, meter: &OutputMeter) -> Result<()> {
        let (transfer, ctx) = (self.transfer, self.ctx);
        ctx.check_cancelled()?;
        if entry.meta.kind == EntryKind::Special {
            let message = "device nodes, pipes, sockets and marks of deleted files are not copied";
            ctx.warn("skipped_special_file", message, Some(&entry.path));
            ctx.finish_entry(&entry.path, Ok(()));
            return Ok(());
        }
        if !entry.is_file() {
            return self.add(entry, EntryData::Empty);
        }
        let mut data = Exact::new(MeteredReader::new(data, meter, ctx), entry.size);
        let Some(copies) = transfer.copies.get(&entry.index) else {
            let result = data.pass_to(|data| self.add(entry, data));
            return result.at_entry(&*entry.path);
        };
        // Archives can be read only once and from front to back.
        let content = spool(&mut data, ctx).at_entry(&*entry.path)?;
        let size = Some(content.size());
        let result = Exact::new(content.cursor(), size).pass_to(|data| self.add(entry, data));
        result.at_entry(&*entry.path)?;
        for copy in copies {
            let meta = copy.meta.as_ref().unwrap_or(&entry.meta).clone();
            let data = MeteredReader::new(content.cursor(), meter, ctx);
            let result = Exact::new(data, size).pass_to(|data| self.write(&copy.path, meta, data));
            result.at_entry(&*copy.path)?;
        }
        Ok(())
    }

    /// Add an entry under its new name.
    fn add(&mut self, entry: &Entry, data: EntryData<'_>) -> Result<()> {
        let transfer = self.transfer;
        (self.before)(entry.index, self.writer)?;
        let Some(file) = transfer.entries.get(&entry.index) else {
            let e = Error::internal("the reader delivered an entry nobody asked for");
            return Err(e.with_entry(&*entry.path));
        };
        let mut meta = file.meta.as_ref().unwrap_or(&entry.meta).clone();
        if let Some(original) = transfer.links.get(&entry.index) {
            let target = transfer.entries[original].path.clone();
            meta.kind = EntryKind::Hardlink { target };
            if self.linked.contains(original) {
                let waiting = self.waiting.entry(*original).or_default();
                waiting.push((file.path.clone(), meta));
                return Ok(());
            }
        }
        self.write(&file.path, meta, data)?;
        self.linked.remove(&entry.index);
        for (path, meta) in self.waiting.remove(&entry.index).unwrap_or_default() {
            self.write(&path, meta, EntryData::Empty)?;
        }
        Ok(())
    }

    fn write(&mut self, path: &str, meta: Metadata, data: EntryData<'_>) -> Result<()> {
        self.ctx.start_entry(path);
        let entry = NewEntry {
            path: path.to_owned(),
            meta,
            data,
        };
        self.writer.add(entry, self.ctx).at_entry(path)
    }
}

/// Data on the way from one archive into another. A writer survives errors in the
/// data and leaves the entry out, but the new archive must not lack anything that
/// the old one has. So they are remembered here.
struct Exact<R> {
    inner: R,
    remaining: Option<u64>,
    failure: Option<Error>,
}

impl<R: Read> Exact<R> {
    fn new(inner: R, size: Option<u64>) -> Self {
        Exact {
            inner,
            remaining: size,
            failure: None,
        }
    }

    /// Let `add` write the data, and fail if anything is wrong with it.
    fn pass_to(mut self, add: impl FnOnce(EntryData<'_>) -> Result<()>) -> Result<()> {
        let size = self.remaining;
        let reader = &mut self;
        add(EntryData::Stream { reader, size })?;
        if self.failure.is_none() {
            // The checksum is only verified at the very end, and a writer that
            // knows the size has stopped before.
            let _ = io::copy(&mut self, &mut io::sink());
        }
        self.failure.map_or(Ok(()), Err)
    }

    fn fail(&mut self, error: Error) -> io::Error {
        self.failure = Some(error.clone());
        error.into()
    }
}

impl<R: Read> Read for Exact<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(error) = &self.failure {
            return Err(error.clone().into());
        }
        let n = match self.inner.read(buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(e) => return Err(self.fail(e.into())),
        };
        if let Some(remaining) = &mut self.remaining {
            match remaining.checked_sub(n as u64) {
                Some(rest) if n > 0 || rest == 0 || buf.is_empty() => *remaining = rest,
                _ => {
                    return Err(self.fail(Error::corrupt(
                        "the unpacked size differs from the size stated in the archive",
                    )));
                }
            }
        }
        Ok(n)
    }
}
