//! Decoded blocks, shared by everybody reading an archive.
//!
//! A file can consist of fragments from many blocks, and a block has fragments
//! of many files, so blocks stay in memory until the last selected entry using
//! them has been read. If that takes too much memory, those that have not been
//! used for the longest time are dropped and decoded again when they are needed.
//!
//! Decoding is slow. [`Session`] does it ahead on other threads, for all handles
//! of the archive together on no more threads than the caller allows.

use std::{
    collections::HashMap,
    ops::Range,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::Scope,
};

use babydeer_core::{Ctx, Error, Result, source::SharedSource};
use sha1::{Digest, Sha1};

use super::{
    block::BlockReader,
    index::{DataBlock, Fragment, Index, Run},
};

/// For decoders at work and what they have produced.
const MEMORY: u64 = 1 << 30;

/// Larger blocks of streaming archives are not kept in memory as a whole.
const MAX_STREAMING_BLOCK: u32 = 128 << 20;

/// An opened archive.
#[derive(Debug)]
pub struct Store {
    pub source: SharedSource,
    pub index: Index,
    state: Mutex<State>,
    /// A block is ready or has been given up.
    changed: Condvar,
}

#[derive(Debug, Default)]
struct State {
    slots: HashMap<usize, Slot>,
    /// How many of the selected entries' pieces are still to be read, by block.
    needs: HashMap<usize, usize>,
    running: usize,
    memory: u64,
    clock: u64,
}

#[derive(Debug)]
enum Slot {
    /// Somebody is decoding it.
    Running,
    Ready {
        block: Arc<Unpacked>,
        /// When it was used last; 0 if never.
        used: u64,
    },
}

/// The content of a block as far as it could be decoded.
#[derive(Debug, Default)]
pub struct Unpacked {
    data: Vec<u8>,
    /// Fragments with a wrong checksum, in ascending order.
    wrong: Vec<usize>,
    /// The first fragment that is not there, and why.
    failure: Option<(usize, Error)>,
}

impl Unpacked {
    /// The data of consecutive fragments up to the first bad one.
    pub fn get(&self, index: &Index, block: &DataBlock, piece: Run) -> (Range<usize>, Result<()>) {
        let first = (piece.first - block.first) as usize;
        let end = first + piece.count as usize;
        // A file can use thousands of fragments of a block that has as many wrong ones.
        let next = self.wrong.partition_point(|&i| i < first);
        let wrong = self.wrong.get(next).filter(|&&i| i < end);
        let missing = self.failure.as_ref().filter(|(i, _)| *i < end);
        let (good, result) = match (wrong, missing) {
            (Some(&i), None) => (i, Err(wrong_checksum())),
            (Some(&i), Some((k, _))) if i < *k => (i, Err(wrong_checksum())),
            (_, Some((k, error))) => ((*k).max(first), Err(error.clone())),
            (None, None) => (end, Ok(())),
        };
        let range = if good > first {
            index.span(
                block,
                Run {
                    first: piece.first,
                    count: (good - first) as u32,
                },
            )
        } else {
            0..0
        };
        (range, result)
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

fn wrong_checksum() -> Error {
    Error::checksum("the SHA-1 of a fragment is wrong")
}

fn is_right(data: &[u8], sha1: &[u8; 20]) -> bool {
    // Fragments without a checksum have zeros in its place.
    *sha1 == [0; 20] || Sha1::digest(data)[..] == sha1[..]
}

impl Store {
    pub fn new(source: SharedSource, index: Index) -> Self {
        Store {
            source,
            index,
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a block is decoded into memory as a whole.
    pub fn is_buffered(&self, block: &DataBlock) -> bool {
        self.index.journaling || block.size.is_some_and(|size| size <= MAX_STREAMING_BLOCK)
    }

    /// Decode a block, or as much of it as possible.
    fn decode(&self, id: usize, mut reader: BlockReader, ctx: &Ctx) -> Unpacked {
        let mut out = Unpacked::default();
        let Some(block) = self.index.blocks.get(id) else {
            return out;
        };
        let fragments = self.index.fragments_of(block);
        let size = u64::from(block.size.unwrap_or(0));
        // Do not trust the size beyond what is common.
        let likely = size.min(block.packed.saturating_mul(64)) as usize;
        let failure = if out.data.try_reserve_exact(likely + (1 << 16)).is_err() {
            Some((0, Error::limit("there is not enough memory for a block")))
        } else if self.index.journaling {
            decode_fragments(&mut reader, fragments, size as usize, &mut out, ctx)
        } else {
            decode_segments(&mut reader, fragments, &mut out, ctx)
        };
        out.failure = failure;
        if out.data.capacity() / 5 * 4 > out.data.len() {
            out.data.shrink_to_fit();
        }
        out
    }

    fn open(&self, id: usize, ctx: &Ctx, stop: Option<&Arc<AtomicBool>>) -> Result<BlockReader> {
        let block = self
            .index
            .blocks
            .get(id)
            .ok_or_else(|| Error::internal("no such block"))?;
        if block.size.is_none() {
            return Err(Error::internal("the size of a block is not known"));
        }
        let end = block.start.checked_add(block.packed);
        if end.is_none_or(|end| end > self.source.size()) {
            return Err(Error::truncated("a data block is missing"));
        }
        let mut reader = BlockReader::open(&self.source, block.start, block.packed, ctx)?;
        if let Some(stop) = stop {
            reader.stop_with(stop.clone());
        }
        let size = u64::from(block.size.unwrap_or(0));
        ctx.limits()
            .check_decoder_memory(reader.header().memory(size))?;
        Ok(reader)
    }
}

/// Decode a d block: all fragments, of which `total` bytes are of interest.
fn decode_fragments(
    reader: &mut BlockReader,
    fragments: &[Fragment],
    total: usize,
    out: &mut Unpacked,
    ctx: &Ctx,
) -> Option<(usize, Error)> {
    const STEP: usize = 1 << 20;
    let mut run = || -> Result<()> {
        reader
            .next_segment()?
            .ok_or_else(|| Error::corrupt("a data block is empty"))?;
        while out.data.len() < total {
            ctx.check_cancelled()?;
            let goal = total.min(out.data.len() + STEP);
            if !reader.read(&mut out.data, 0, goal)? {
                break;
            }
        }
        if out.data.len() < total {
            return Err(Error::truncated(
                "a data block is shorter than it should be",
            ));
        }
        Ok(())
    };
    let mut failure = run().err();
    for (i, fragment) in fragments.iter().enumerate() {
        let start = fragment.offset as usize;
        match out.data.get(start..start + fragment.size as usize) {
            Some(data) if is_right(data, &fragment.sha1) => {}
            Some(_) => out.wrong.push(i),
            None => {
                let error = failure
                    .take()
                    .unwrap_or_else(|| Error::corrupt("a fragment is missing"));
                return Some((i, error));
            }
        }
    }
    None
}

/// Decode a block of a streaming archive, in which each segment is a fragment.
fn decode_segments(
    reader: &mut BlockReader,
    fragments: &[Fragment],
    out: &mut Unpacked,
    ctx: &Ctx,
) -> Option<(usize, Error)> {
    const STEP: usize = 1 << 20;
    for (i, fragment) in fragments.iter().enumerate() {
        let mut run = || -> Result<bool> {
            reader
                .next_segment()?
                .ok_or_else(|| Error::corrupt("a segment is missing"))?;
            let start = out.data.len();
            let size = fragment.size as usize;
            let mut goal = start + STEP;
            while reader.read(&mut out.data, start, goal)? {
                ctx.check_cancelled()?;
                if out.data.len() - start > size {
                    break;
                }
                goal = out.data.len() + STEP;
            }
            if out.data.len() - start != size {
                return Err(Error::corrupt("a segment has another size than stated"));
            }
            reader.end_segment()?;
            Ok(is_right(&out.data[start..], &fragment.sha1))
        };
        match run() {
            Ok(true) => {}
            Ok(false) => out.wrong.push(i),
            Err(error) => return Some((i, error)),
        }
    }
    None
}

impl State {
    /// Drop blocks that have been used, until `needed` bytes fit in.
    fn make_room(&mut self, needed: u64) -> bool {
        while self.memory.saturating_add(needed) > MEMORY {
            let oldest = self
                .slots
                .iter()
                .filter_map(|(&id, slot)| match slot {
                    Slot::Ready { used, .. } if *used > 0 => Some((*used, id)),
                    _ => None,
                })
                .min();
            match oldest {
                Some((_, id)) => self.remove(id),
                None => return false,
            }
        }
        true
    }

    /// Drop a block, unless it is only just being decoded.
    fn remove(&mut self, id: usize) {
        if let Some(Slot::Ready { block, .. }) = self.slots.get(&id) {
            self.memory -= block.data.capacity() as u64;
            self.slots.remove(&id);
        }
    }
}

/// The right to decode a block, and the duty to say when it is done.
struct Claim<'a> {
    store: &'a Store,
    id: usize,
    /// Memory accounted for.
    memory: u64,
}

impl Claim<'_> {
    fn finish(mut self, block: Arc<Unpacked>, ahead: bool) {
        let mut state = self.store.state();
        state.memory -= std::mem::take(&mut self.memory);
        let cancelled = matches!(&block.failure, Some((_, e)) if e.is_cancelled());
        if state.needs.contains_key(&self.id) && !cancelled {
            state.memory += block.data.capacity() as u64;
            let used = if ahead { 0 } else { state.clock };
            state.slots.insert(self.id, Slot::Ready { block, used });
        }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut state = self.store.state();
        state.running -= 1;
        state.memory -= self.memory;
        if let Some(Slot::Running) = state.slots.get(&self.id) {
            state.slots.remove(&self.id);
        }
        drop(state);
        self.store.changed.notify_all();
    }
}

/// Reading a number of entries with the help of other threads.
#[derive(Debug)]
pub struct Session<'a> {
    store: &'a Store,
    ctx: &'a Ctx,
    /// Blocks in the order in which they are needed first.
    plan: Vec<usize>,
    /// Up to where the plan has been carried out.
    next: Mutex<usize>,
    helpers: AtomicUsize,
    stop: Arc<AtomicBool>,
    /// Pieces that have been announced to the store but not been read yet.
    needs: Mutex<HashMap<usize, usize>>,
}

impl<'a> Session<'a> {
    pub fn new(store: &'a Store, entries: &[usize], ctx: &'a Ctx) -> Self {
        let mut plan = Vec::new();
        let mut needs = HashMap::new();
        for &entry in entries {
            for (block, _) in store.index.filled_pieces(entry) {
                let Some(id) = block.filter(|&b| store.is_buffered(&store.index.blocks[b])) else {
                    continue;
                };
                let count = needs.entry(id).or_insert(0);
                if *count == 0 {
                    plan.push(id);
                }
                *count += 1;
            }
        }
        let mut state = store.state();
        for (&id, &count) in &needs {
            *state.needs.entry(id).or_insert(0) += count;
        }
        drop(state);
        Session {
            store,
            ctx,
            plan,
            next: Mutex::new(0),
            helpers: AtomicUsize::new(0),
            stop: Arc::default(),
            needs: Mutex::new(needs),
        }
    }

    /// Get a decoded block, for one of the announced pieces.
    pub fn block<'s>(&'s self, scope: &'s Scope<'s, '_>, id: usize) -> Result<Arc<Unpacked>> {
        self.call_helpers(scope);
        let mut state = self.store.state();
        loop {
            self.ctx.check_cancelled()?;
            state.clock += 1;
            let now = state.clock;
            match state.slots.get_mut(&id) {
                Some(Slot::Ready { block, used }) => {
                    let block = block.clone();
                    *used = now;
                    drop(state);
                    self.forget(id, 1);
                    return Ok(block);
                }
                Some(Slot::Running) => {
                    state = self
                        .store
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                None => {
                    state.slots.insert(id, Slot::Running);
                    state.running += 1;
                    drop(state);
                    let claim = Claim {
                        store: self.store,
                        id,
                        memory: 0,
                    };
                    let block = self.decode(claim, false);
                    self.forget(id, 1);
                    return block.ok_or_else(Error::cancelled);
                }
            }
        }
    }

    /// Decode a claimed block. `None` if that has to wait, which only helpers do.
    fn decode(&self, mut claim: Claim<'_>, helper: bool) -> Option<Arc<Unpacked>> {
        let block = match self
            .store
            .open(claim.id, self.ctx, helper.then_some(&self.stop))
        {
            Ok(reader) => {
                let size = self.store.index.blocks[claim.id].size.unwrap_or(0);
                let memory = reader.header().memory(size.into());
                let mut state = self.store.state();
                let fits = state.make_room(memory);
                if helper && !fits && state.running > 1 {
                    return None;
                }
                state.memory += memory;
                claim.memory = memory;
                drop(state);
                self.store.decode(claim.id, reader, self.ctx)
            }
            Err(error) => Unpacked {
                failure: Some((0, error)),
                ..Unpacked::default()
            },
        };
        let block = Arc::new(block);
        claim.finish(block.clone(), helper);
        Some(block)
    }

    /// `count` pieces of a block are not needed any more.
    pub fn forget(&self, id: usize, count: usize) {
        let mut state = self.store.state();
        let mut own = self.needs.lock().unwrap_or_else(PoisonError::into_inner);
        let count = match own.get_mut(&id) {
            Some(left) => {
                let count = count.min(*left);
                *left -= count;
                count
            }
            None => 0,
        };
        if let Some(left) = state.needs.get_mut(&id) {
            *left -= count.min(*left);
            if *left == 0 {
                state.needs.remove(&id);
                state.remove(id);
            }
        }
    }

    /// The next block worth decoding ahead.
    fn claim(&self) -> Option<Claim<'a>> {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.store.state();
        if self.stop.load(Ordering::Relaxed) || state.running >= self.ctx.threads() {
            return None;
        }
        while let Some(&id) = self.plan.get(*next) {
            if !state.needs.contains_key(&id) || state.slots.contains_key(&id) {
                *next += 1;
                continue;
            }
            // An estimate; the header of the block tells more.
            let size = self.store.index.blocks[id].size.unwrap_or(0);
            if !state.make_room(size.into()) {
                return None;
            }
            state.slots.insert(id, Slot::Running);
            state.running += 1;
            return Some(Claim {
                store: self.store,
                id,
                memory: 0,
            });
        }
        None
    }

    fn call_helpers<'s>(&'s self, scope: &'s Scope<'s, '_>) {
        while self.helpers.load(Ordering::Relaxed) + 1 < self.ctx.threads() {
            let Some(first) = self.claim() else { return };
            self.helpers.fetch_add(1, Ordering::Relaxed);
            scope.spawn(move || {
                let mut claim = Some(first);
                while let Some(c) = claim {
                    claim = self.decode(c, true).and_then(|_| self.claim());
                }
                self.helpers.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    /// Nothing more will be read. Helpers stop as soon as they can.
    pub fn end(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let left: Vec<(usize, usize)> = self
            .needs
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(&id, &count)| (id, count))
            .collect();
        for (id, count) in left {
            self.forget(id, count);
        }
    }
}
