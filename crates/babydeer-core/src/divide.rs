//! Reading an archive on several threads.

use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap},
    hash::Hash,
    io::{self, Read},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, PoisonError},
    thread,
};

use crate::{
    ctx::Ctx,
    engine::Archive,
    entry::{ArchiveInfo, Entry},
    error::{Error, ErrorCode, Result},
    reader::{ArchiveReader, EntrySink, FailingReader, Flow, Selection},
};

/// Use several threads only when there is enough to do.
const PARALLEL_MIN_BYTES: u64 = 4 << 20;

/// Even an empty file costs a few system calls.
const ENTRY_COST: u64 = 16 << 10;

/// A reader that has to be content with a part of the memory. As soon as an entry
/// needs more, it stops and remembers what is left to do.
struct Modest<'a> {
    reader: &'a mut dyn ArchiveReader,
    postponed: BTreeSet<usize>,
}

impl<'a> Modest<'a> {
    fn new(reader: &'a mut dyn ArchiveReader) -> Self {
        Modest {
            reader,
            postponed: BTreeSet::new(),
        }
    }
}

impl ArchiveReader for Modest<'_> {
    fn info(&self) -> &ArchiveInfo {
        self.reader.info()
    }

    fn entries(&self) -> &[Entry] {
        self.reader.entries()
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let is_selected = |e: &&Entry| selection.contains(e.index);
        let entries = self.reader.entries().iter().filter(is_selected);
        let mut left: BTreeSet<usize> = entries.map(|e| e.index).collect();
        let mut is_short_of_memory = false;
        let mut has_failed = false;
        let mut head = [0; 1024];
        let result =
            self.reader
                .read_entries(selection, ctx, &mut |entry: &Entry, data: &mut dyn Read| {
                    // Decoders ask for their memory before they produce anything.
                    let count = match read_some(data, &mut head, ctx) {
                        Ok(count) => count,
                        Err(e) if is_limit(&e) => {
                            is_short_of_memory = true;
                            return Ok(Flow::Stop);
                        }
                        Err(e) => {
                            left.remove(&entry.index);
                            return sink.entry(entry, &mut FailingReader::new(e));
                        }
                    };
                    left.remove(&entry.index);
                    let result = sink.entry(entry, &mut head[..count].chain(data));
                    has_failed |= result.is_err();
                    result
                });
        match result {
            Err(e) if has_failed || !is_limit(&e) => Err(e),
            Err(_) => {
                self.postponed = left;
                Ok(())
            }
            Ok(()) => {
                if is_short_of_memory {
                    self.postponed = left;
                }
                Ok(())
            }
        }
    }
}

/// A reader that breaks down must not take the whole program with it.
fn without_panic(work: impl FnOnce() -> Result<()>) -> Result<()> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(Error::internal("a reading thread panicked")))
}

fn is_limit(error: &Error) -> bool {
    error.code() == ErrorCode::LimitExceeded
}

fn read_some(data: &mut dyn Read, buf: &mut [u8], ctx: &Ctx) -> Result<usize> {
    loop {
        ctx.check_cancelled()?;
        match data.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => return Ok(result?),
        }
    }
}

impl Archive {
    /// Let `work` read the selected entries. If it is worthwhile, it is called
    /// on several threads, each time with its own reader and a part of the
    /// entries.
    ///
    /// Entries that share compression state or have one of the same `keys` stay
    /// together and in order. Threads share the memory for decoders. Entries that
    /// need more than that have to wait for a turn with fewer threads.
    ///
    /// A fatal error stops everything through the contexts of the parts. After any
    /// other error the rest is completed, so that the result does not depend on
    /// which thread was faster.
    pub(crate) fn divide<K: IntoIterator<Item: Eq + Hash>>(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        keys: impl Fn(&Entry) -> K,
        work: impl Fn(&mut dyn ArchiveReader, &Selection, &Ctx) -> Result<()> + Sync,
    ) -> Result<()> {
        let is_fatal = |result: &Result<()>| result.as_ref().is_err_and(Error::is_fatal);
        let mut threads = ctx.threads();
        let (mut result, mut rest) = self.divide_among(threads, selection, ctx, &keys, &work);
        while !rest.is_empty() && !is_fatal(&result) {
            threads /= 2;
            let selection = Selection::Indices(rest);
            let later;
            (later, rest) = self.divide_among(threads, &selection, ctx, &keys, &work);
            if result.is_ok() || is_fatal(&later) {
                result = later;
            }
        }
        result
    }

    /// Also returns the entries that need more memory than each of so many threads
    /// can have. A single one has got all of it.
    fn divide_among<K: IntoIterator<Item: Eq + Hash>>(
        &mut self,
        threads: usize,
        selection: &Selection,
        ctx: &Ctx,
        keys: impl Fn(&Entry) -> K,
        work: impl Fn(&mut dyn ArchiveReader, &Selection, &Ctx) -> Result<()> + Sync,
    ) -> (Result<()>, BTreeSet<usize>) {
        if selection.is_empty() {
            return (Ok(()), BTreeSet::new());
        }
        let groups = if threads > 1 && self.reader.is_listed() {
            self.group(selection, keys)
        } else {
            Groups::default()
        };
        let wanted = if groups.bytes >= PARALLEL_MIN_BYTES {
            threads.min(groups.count())
        } else {
            1
        };
        let mut forks: Vec<_> = (1..wanted).map_while(|_| self.reader.fork()).collect();
        let helpers = forks.len();
        if helpers == 0 {
            let work = || work(&mut *self.reader, selection, ctx);
            return (without_panic(work), BTreeSet::new());
        }

        let parts = groups.distribute(helpers + 1);
        let all = parts.iter().map(|part| u128::from(part.cost)).sum::<u128>();
        // A large file may be the last one that is done. Some formats can use several
        // threads for it, so it gets them right away.
        let share = |part: &Part| threads as u128 * u128::from(part.cost) / all.max(1);
        let ctx = ctx.divided_by(parts.len()).stoppable();
        let readers = std::iter::once(&mut self.reader).chain(&mut forks);
        let queue: Mutex<Vec<_>> = Mutex::new(readers.zip(parts).collect());
        let next = || queue.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let postponed = Mutex::new(BTreeSet::new());
        let failure: Mutex<Option<Error>> = Mutex::new(None);
        let work_off = || {
            while let Some((reader, part)) = next() {
                let mut reader = Modest::new(&mut **reader);
                let ctx = ctx.with_threads(share(&part) as usize);
                let work = || work(&mut reader, &part.entries, &ctx);
                let result = without_panic(work);
                if !reader.postponed.is_empty() {
                    let mut all = postponed.lock().unwrap_or_else(PoisonError::into_inner);
                    all.append(&mut reader.postponed);
                }
                let Err(e) = result else { continue };
                let mut failure = failure.lock().unwrap_or_else(PoisonError::into_inner);
                // Once stopped, the others fail only for that reason.
                if !ctx.is_stopped() && (e.is_fatal() || failure.is_none()) {
                    if e.is_fatal() {
                        ctx.stop();
                    }
                    *failure = Some(e);
                }
            }
        };
        thread::scope(|scope| {
            for _ in 0..helpers {
                // If the system has no thread left, the others do its work.
                let _ = thread::Builder::new().spawn_scoped(scope, work_off);
            }
            work_off();
        });
        let failure = failure.into_inner().unwrap_or_else(PoisonError::into_inner);
        let postponed = postponed
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        (failure.map_or(Ok(()), Err), postponed)
    }

    /// Find out which entries have to stay together.
    fn group<K: IntoIterator<Item: Eq + Hash>>(
        &self,
        selection: &Selection,
        keys: impl Fn(&Entry) -> K,
    ) -> Groups {
        let mut sets = Sets::default();
        let mut set_of_block: HashMap<usize, usize> = HashMap::new();
        let mut set_of_key: HashMap<K::Item, usize> = HashMap::new();
        let mut members = Vec::new();
        let selected = |e: &&Entry| selection.contains(e.index);
        for entry in self.entries().iter().filter(selected) {
            let set = *set_of_block
                .entry(self.reader.block(entry.index))
                .or_insert_with(|| sets.add());
            for key in keys(entry) {
                sets.join(set, *set_of_key.entry(key).or_insert(set));
            }
            members.push((entry.index, set));
        }
        let mut groups = Groups {
            costs: vec![0; sets.0.len()],
            ..Groups::default()
        };
        for (index, set) in &mut members {
            *set = sets.root(*set);
            let entry = &self.entries()[*index];
            // Sizes are claims of the archive and may be absurd.
            let size = entry.size.or(entry.packed_size).unwrap_or(0);
            let cost = &mut groups.costs[*set];
            *cost = cost.saturating_add(size).saturating_add(ENTRY_COST);
            groups.bytes = groups.bytes.saturating_add(size);
        }
        groups.members = members;
        groups
    }
}

/// Entries sorted into groups that can be read independently of each other.
#[derive(Default)]
struct Groups {
    /// Index and group number of every entry.
    members: Vec<(usize, usize)>,
    /// What reading a group costs; 0 for numbers that are not in use.
    costs: Vec<u64>,
    bytes: u64,
}

/// What one of several threads has to do.
struct Part {
    entries: Selection,
    cost: u64,
}

impl Groups {
    fn count(&self) -> usize {
        self.costs.iter().filter(|cost| **cost > 0).count()
    }

    /// Make parts of about the same cost. `count` must not exceed the number of
    /// groups.
    fn distribute(self, count: usize) -> Vec<Part> {
        let mut order: Vec<usize> = (0..self.costs.len()).collect();
        order.retain(|&group| self.costs[group] > 0);
        order.sort_by_key(|&group| Reverse(self.costs[group]));
        let mut costs = vec![0u64; count];
        let mut part_of = vec![0; self.costs.len()];
        for group in order {
            let lightest = (0..count).min_by_key(|&part| costs[part]).unwrap_or(0);
            costs[lightest] = costs[lightest].saturating_add(self.costs[group]);
            part_of[group] = lightest;
        }
        let mut entries = vec![BTreeSet::new(); count];
        for (index, group) in self.members {
            entries[part_of[group]].insert(index);
        }
        let parts = entries.into_iter().zip(costs);
        parts
            .map(|(entries, cost)| Part {
                entries: Selection::Indices(entries),
                cost,
            })
            .collect()
    }
}

/// Numbered sets that can be joined (union-find). Points from each set to one
/// it has been joined with, or to itself.
#[derive(Default)]
struct Sets(Vec<usize>);

impl Sets {
    fn add(&mut self) -> usize {
        self.0.push(self.0.len());
        self.0.len() - 1
    }

    /// The number that stands for everything joined with `set`.
    fn root(&mut self, mut set: usize) -> usize {
        while self.0[set] != set {
            self.0[set] = self.0[self.0[set]];
            set = self.0[set];
        }
        set
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }
}
