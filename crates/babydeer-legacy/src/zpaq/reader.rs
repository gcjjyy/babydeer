//! Reading ZPAQ archives.

use std::{
    fs,
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    thread::Scope,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, Error, ErrorCode, Result,
    format::{Input, OpenOptions},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{ConcatSource, FileSource, SharedSource, SourceExt},
    writer::RawEntry,
};
use sha1::{Digest, Sha1};

use super::{
    FORMAT,
    block::{BlockReader, MAGIC, MARK, search_block},
    coder,
    crypt::{Cipher, Decrypted, SALT_LEN},
    index::{Index, Run, Walker, update_number},
    store::{Session, Store, Unpacked},
    writer,
};

pub struct ZpaqReader {
    info: ArchiveInfo,
    store: Arc<Store>,
    direct: Option<Direct>,
}

/// Whether an archive starts here.
pub fn starts_archive(head: &[u8]) -> bool {
    head.starts_with(&MAGIC) || head.starts_with(&MARK)
}

/// The path of part `number` of an archive that was made with a name such as
/// `part???.zpaq`, and the number of the given part.
fn part_path(path: &Path, number: impl Fn(u64) -> u64) -> Option<(PathBuf, u64)> {
    let name = path.file_name()?.to_str()?;
    let stem_len = name.len().checked_sub(5)?;
    let (stem, extension) = name.split_at_checked(stem_len)?;
    if !extension.eq_ignore_ascii_case(".zpaq") {
        return None;
    }
    let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &stem[prefix.len()..];
    let current = digits.parse().ok()?;
    let width = digits.len();
    let other = format!("{:0width$}", number(current));
    if other.len() != width {
        return None;
    }
    Some((
        path.with_file_name(format!("{prefix}{other}{extension}")),
        current,
    ))
}

/// The first part, if `path` is a later one. Whether an encrypted file belongs to others
/// comes out with the password, see [`unlock`].
pub fn first_part(path: &Path) -> Option<PathBuf> {
    let (first, number) = part_path(path, |_| 1)?;
    if number < 2 || !first.is_file() {
        return None;
    }
    let source = FileSource::shared(path).ok()?;
    let head = source.read_up_to_at(0, MARK.len()).ok()?;
    // Everything but the first update starts with a higher number.
    let is_later =
        starts_archive(&head) && update_number(&source, 0).is_some_and(|number| number > 1);
    is_later.then_some(first)
}

/// The first of several numbered files, and where `path` begins if all are put together.
struct Beginning {
    path: PathBuf,
    source: SharedSource,
    offset: u64,
}

impl Beginning {
    fn of(path: &Path) -> Option<Self> {
        let (first, number) = part_path(path, |_| 1)?;
        if number < 2 {
            return None;
        }
        let source = FileSource::shared(&first).ok()?;
        let mut offset = source.size();
        for n in 2..number {
            let (earlier, _) = part_path(path, |_| n)?;
            offset = offset.checked_add(fs::metadata(earlier).ok()?.len())?;
        }
        Some(Beginning {
            path: first,
            source,
            offset,
        })
    }
}

pub fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<ZpaqReader> {
    let mut parts = vec![input.source.clone()];
    let mut volumes: Vec<PathBuf> = input.path.clone().into_iter().collect();
    let (cipher, beginning) = unlock(&input, options, ctx)?;
    if let Some(Beginning { path, source, .. }) = beginning {
        (parts, volumes) = (vec![source], vec![path]);
    }
    let combine = |parts: &[SharedSource]| -> SharedSource {
        let source = match parts {
            [single] => single.clone(),
            _ => Arc::new(ConcatSource::new(parts.to_vec())),
        };
        match &cipher {
            Some(cipher) => Arc::new(Decrypted {
                source,
                cipher: cipher.clone(),
            }),
            None => source,
        }
    };

    let mut walker = Walker::new(combine(&parts), &input.name, options, ctx);
    walker.walk()?;
    while let Some(path) = volumes.last()
        && let Some((next, _)) = part_path(path, |n| n.saturating_add(1))
        && let Ok(part) = FileSource::shared(&next)
    {
        let start = walker.source.size();
        parts.push(part);
        let source = combine(&parts);
        if update_number(&source, start) != Some(walker.next_fragment()) {
            // Another archive with a similar name.
            break;
        }
        walker.source = source;
        walker.position = start;
        walker.walk()?;
        volumes.push(next);
    }

    let source = walker.source.clone();
    let mut index = walker.finish();
    describe_methods(&mut index, &source, ctx);
    let encrypted = cipher.is_some();
    for entry in &mut index.entries {
        entry.encrypted = encrypted;
    }
    let variant = match (index.journaling, index.versions) {
        (true, 1) => "journaling, 1 version".to_owned(),
        (true, n) => format!("journaling, {n} versions"),
        (false, _) => "streaming".to_owned(),
    };
    let info = ArchiveInfo {
        format: FORMAT.id.to_owned(),
        variant: Some(variant),
        solid: index.shared_blocks,
        encrypted,
        names_encrypted: encrypted,
        name_encoding: index.name_encoding.clone(),
        volumes: if volumes.len() > 1 {
            volumes
        } else {
            Vec::new()
        },
        damaged: index.damaged,
        ..ArchiveInfo::default()
    };
    Ok(ZpaqReader {
        info,
        store: Arc::new(Store::new(source, index)),
        direct: None,
    })
}

/// The cipher of an encrypted archive, and its beginning if that is in another file.
fn unlock(
    input: &Input,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<(Option<Cipher>, Option<Beginning>)> {
    /// How far to look for a block in what may be a damaged archive.
    const SEARCH: u64 = 1 << 20;
    let source = &input.source;
    let head = source.read_up_to_at(0, SALT_LEN + MARK.len())?;
    if starts_archive(&head) {
        return Ok((None, None));
    }
    // Nothing tells encrypted archives from garbage, except that they cannot
    // contain anything that makes sense.
    let mut start = coder::Input::new(source.clone(), 0, SEARCH);
    if search_block(&mut start, ctx)?.is_some() {
        if options.lenient {
            return Ok((None, None));
        }
        return Err(Error::corrupt("the archive does not start with a block"));
    }
    let Some((salt, first)) = head.split_first_chunk::<SALT_LEN>() else {
        return Err(Error::truncated("the archive is too short"));
    };
    // Later parts go on with the encryption of the first one, whose salt they need.
    let mut beginning = input.path.as_deref().and_then(Beginning::of);
    let mut first_salt = [0; SALT_LEN];
    if let Some(Beginning { source, .. }) = &beginning
        && (source.read_exact_at(0, &mut first_salt).is_err() || starts_archive(&first_salt))
    {
        beginning = None;
    }
    let passwords = &options.passwords;
    let (cipher, is_first) = passwords.unlock(input.path.as_deref(), None, |password| {
        ctx.check_cancelled()?;
        let cipher = Cipher::new(password, salt)?;
        if fits(&cipher, SALT_LEN as u64, first) {
            return Ok(Some((cipher, true)));
        }
        let Some(Beginning { offset, .. }) = beginning else {
            return Ok(None);
        };
        let cipher = Cipher::new(password, &first_salt)?;
        Ok(fits(&cipher, offset, &head).then_some((cipher, false)))
    })?;
    Ok((Some(cipher), beginning.filter(|_| !is_first)))
}

/// Whether something that starts an archive appears if these bytes are decrypted.
fn fits(cipher: &Cipher, offset: u64, start: &[u8]) -> bool {
    let mut start = start.to_vec();
    cipher.apply(offset, &mut start);
    starts_archive(&start)
}

/// Find out how files in a journaling archive are compressed, for which the
/// headers of their blocks have to be read.
fn describe_methods(index: &mut Index, source: &SharedSource, ctx: &Ctx) {
    /// Reading more would make opening the archive slow.
    const MAX_BLOCKS: usize = 200;
    if !index.journaling || index.without_data || index.blocks.len() > MAX_BLOCKS {
        return;
    }
    let methods: Vec<Option<String>> = index
        .blocks
        .iter()
        .map(|block| {
            let reader = BlockReader::open(source, block.start, block.packed.min(1024), ctx);
            Some(reader.ok()?.header().method())
        })
        .collect();
    let used: Vec<Option<String>> = (0..index.entries.len())
        .map(|entry| methods.get(index.pieces(entry).next()?.0?)?.clone())
        .collect();
    for (entry, method) in index.entries.iter_mut().zip(used) {
        entry.method = method;
    }
}

impl ArchiveReader for ZpaqReader {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.store.index.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let index = &self.store.index;
        let selected: Vec<usize> = (0..index.entries.len())
            .filter(|&i| selection.contains(i))
            .collect();
        let session = Session::new(&self.store, &selected, ctx);
        let direct = &mut self.direct;
        let store = &*self.store;
        std::thread::scope(|scope| {
            let mut run = || {
                for &i in &selected {
                    ctx.check_cancelled()?;
                    let content = Content {
                        store,
                        session: &session,
                        scope,
                        ctx,
                        direct,
                        pieces: Box::new(index.filled_pieces(i)),
                        from: From::Nothing,
                        failure: None,
                    };
                    let entry = &index.entries[i];
                    // In streaming archives the sizes are only comments.
                    let data = VerifyingReader::new(content, entry.size, None);
                    match deliver(sink, entry, Ok(Box::new(data)))? {
                        Flow::Continue => {}
                        Flow::Stop => break,
                    }
                }
                Ok(())
            };
            let result = run();
            session.end();
            result
        })
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        writer::read_raw(&self.store, keep, ctx, sink)
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(ZpaqReader {
            info: self.info.clone(),
            store: self.store.clone(),
            direct: None,
        }))
    }

    fn block(&self, index: usize) -> usize {
        let first = self.store.index.filled_pieces(index).next();
        first
            .and_then(|(block, _)| block)
            // Entries without data can be read by anyone.
            .unwrap_or(self.store.index.blocks.len() + index)
    }
}

/// The data of an entry.
struct Content<'s, 'e, 'a, 'd> {
    store: &'a Store,
    session: &'s Session<'a>,
    scope: &'s Scope<'s, 'e>,
    ctx: &'a Ctx,
    direct: &'d mut Option<Direct>,
    pieces: Box<dyn Iterator<Item = (Option<usize>, Run)> + 'a>,
    from: From,
    /// To be reported after the data before it.
    failure: Option<Error>,
}

/// Where the next bytes are.
enum From {
    Nothing,
    Block(Arc<Unpacked>, Range<usize>),
    /// Segments of a block that is decoded on the way.
    Direct {
        block: usize,
        segments: Range<u32>,
    },
}

impl Content<'_, '_, '_, '_> {
    fn next_piece(&mut self) -> Result<bool> {
        let Some((block, piece)) = self.pieces.next() else {
            return Ok(false);
        };
        if self.store.index.without_data {
            return Err(Error::new(
                ErrorCode::MissingVolume,
                "this is only the index of an archive, the data is in another file",
            ));
        }
        let Some(id) = block else {
            if piece.first < self.store.index.first_fragment {
                return Err(Error::new(
                    ErrorCode::MissingVolume,
                    "the data is in an earlier part of the archive, which is missing",
                ));
            }
            return Err(Error::corrupt("the archive lacks a part of the data"));
        };
        let block = &self.store.index.blocks[id];
        if self.store.is_buffered(block) {
            let unpacked = self.session.block(self.scope, id)?;
            let (range, result) = unpacked.get(&self.store.index, block, piece);
            self.failure = result.err();
            self.from = From::Block(unpacked, range);
        } else {
            self.from = From::Direct {
                block: id,
                segments: piece.first..piece.first.saturating_add(piece.count),
            };
        }
        Ok(true)
    }
}

impl Read for Content<'_, '_, '_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match &mut self.from {
                From::Nothing => {}
                From::Block(block, range) => {
                    let data = &block.data()[range.clone()];
                    let n = data.len().min(buf.len());
                    if n > 0 {
                        buf[..n].copy_from_slice(&data[..n]);
                        range.start += n;
                        return Ok(n);
                    }
                }
                From::Direct { block, segments } => {
                    while segments.start < segments.end {
                        let direct = Direct::find(
                            self.direct,
                            self.store,
                            *block,
                            segments.start,
                            self.ctx,
                        )?;
                        let n = direct.copy_to(buf)?;
                        if n > 0 {
                            return Ok(n);
                        }
                        segments.start += 1;
                    }
                }
            }
            if let Some(error) = self.failure.take() {
                return Err(error.into());
            }
            self.from = From::Nothing;
            if !self.next_piece()? {
                return Ok(0);
            }
        }
    }
}

impl Drop for Content<'_, '_, '_, '_> {
    fn drop(&mut self) {
        // The rest will not be read.
        for (block, _) in &mut self.pieces {
            if let Some(id) = block {
                self.session.forget(id, 1);
            }
        }
    }
}

/// Decodes a block of a streaming archive without keeping all of it, because the
/// size of a segment is not known or too large.
struct Direct {
    block: usize,
    reader: BlockReader,
    /// Number of the segment the data comes from.
    segment: u32,
    sha1: Sha1,
    /// Decoded data; `at` is the first byte not passed on yet.
    out: Vec<u8>,
    at: usize,
    ended: bool,
}

impl Direct {
    /// Be ready to read a segment, or to go on reading it.
    fn find<'d>(
        current: &'d mut Option<Direct>,
        store: &Store,
        block: usize,
        segment: u32,
        ctx: &Ctx,
    ) -> Result<&'d mut Direct> {
        let usable = current
            .as_ref()
            .is_some_and(|d| d.block == block && d.segment <= segment);
        let mut direct = match current.take() {
            Some(direct) if usable => direct,
            _ => Self::open(store, block, ctx)?,
        };
        // Later segments depend on earlier ones.
        while direct.segment < segment {
            ctx.check_cancelled()?;
            while direct.fill()? {
                direct.at = direct.out.len();
            }
            direct.next()?;
        }
        Ok(current.insert(direct))
    }

    fn open(store: &Store, id: usize, ctx: &Ctx) -> Result<Self> {
        let block = &store.index.blocks[id];
        let reader = BlockReader::open(&store.source, block.start, block.packed, ctx)?;
        ctx.limits()
            .check_decoder_memory(reader.header().memory(0))?;
        let mut direct = Direct {
            block: id,
            reader,
            segment: block.first.wrapping_sub(1),
            sha1: Sha1::new(),
            out: Vec::new(),
            at: 0,
            ended: true,
        };
        direct.next()?;
        Ok(direct)
    }

    fn next(&mut self) -> Result<()> {
        self.reader
            .next_segment()?
            .ok_or_else(|| Error::corrupt("a segment is missing"))?;
        self.segment = self.segment.wrapping_add(1);
        self.sha1.reset();
        self.out.clear();
        self.at = 0;
        self.ended = false;
        Ok(())
    }

    /// Have at least one byte, unless the segment has ended.
    fn fill(&mut self) -> Result<bool> {
        const STEP: usize = 1 << 16;
        while self.at == self.out.len() && !self.ended {
            if !self.reader.needs_history() {
                self.out.clear();
                self.at = 0;
            }
            let more = self
                .reader
                .read(&mut self.out, 0, self.at.saturating_add(STEP))?;
            self.sha1.update(&self.out[self.at..]);
            if !more {
                self.ended = true;
                if let Some(sha1) = self.reader.end_segment()?
                    && self.sha1.finalize_reset()[..] != sha1
                {
                    return Err(Error::checksum("the SHA-1 of a segment is wrong"));
                }
            }
        }
        Ok(self.at < self.out.len())
    }

    fn copy_to(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.fill()?;
        let data = &self.out[self.at..];
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        self.at += n;
        Ok(n)
    }
}
