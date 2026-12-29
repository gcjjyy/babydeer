//! Opening archives and reading entries.

use std::{
    io::{self, Read},
    path::PathBuf,
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, ErrorCode, Password, Result,
    charset::NameDecoder,
    format::{FormatInfo, Input, OpenOptions},
    password::Passwords,
    reader::{ArchiveReader, EntrySink, Flow, Selection, deliver},
    source::{SharedSource, SourceExt},
};

use crate::{
    MAGIC,
    archive::{Builder, Chain, Codec, CommentEncoding, Encryption, Member, Part, Volume},
    crypto::{Cbc, DecryptReader, FileCipher, KeyStore, Keys5, Legacy},
    header4, header5,
    headers::{End, Scan},
    packed::{Packed, PackedReader, Verifier},
    unpack::{Job, Unpacker, too_short},
    volume::{FilePool, Naming, find_next, later_names},
};

/// The part of an opened archive that does not change.
struct Archive {
    info: ArchiveInfo,
    entries: Vec<Entry>,
    data: Data,
}

/// Everything needed to get at the data of entries and comments.
struct Data {
    volumes: Vec<Volume>,
    members: Vec<Member>,
    chains: Vec<Chain>,
    keys: KeyStore,
    passwords: Arc<Passwords>,
    path: Option<PathBuf>,
    /// What the decoders of all readers may use together.
    decoder_memory: Option<u64>,
}

/// The three generations of headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Before RAR 1.5.
    Early,
    /// RAR 1.5 to 4.
    Old,
    /// Since RAR 5.
    New,
}

impl Layout {
    fn of(source: &SharedSource) -> Result<Self> {
        let head = source.read_up_to_at(0, MAGIC.len() + 2)?;
        if head.starts_with(crate::early::MAGIC) {
            return Ok(Layout::Early);
        }
        match head.strip_prefix(MAGIC) {
            Some([0, ..]) => Ok(Layout::Old),
            Some([1, 0]) => Ok(Layout::New),
            Some([_, ..]) => Err(Error::unsupported_format(
                "the archive was made by a future version of RAR",
            )),
            _ => Err(Error::corrupt("the file is not a RAR archive")),
        }
    }
}

pub(crate) fn open(
    format: &FormatInfo,
    input: Input,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<RarReader> {
    let layout = Layout::of(&input.source)?;
    let keys = KeyStore::new();
    let mut scan = Scan {
        ctx,
        options,
        keys: &keys,
        path: input.path.as_deref(),
        naming: Naming::Numbered,
        out: Builder::new(options.lenient),
    };
    let mut volumes = vec![Volume {
        path: input.path.clone(),
        source: Arc::clone(&input.source),
    }];
    let pool = Arc::new(FilePool::default());
    let mut budget = crate::recovery::budget(ctx);
    loop {
        let number = volumes.len() - 1;
        if options.lenient && layout == Layout::Old {
            match crate::recovery::repair(&volumes[number].source, ctx, &mut budget) {
                Ok(Some(repaired)) => volumes[number].source = repaired,
                Err(error) if error.is_fatal() => return Err(error),
                _ => {}
            }
        }
        let source = Arc::clone(&volumes[number].source);
        let end = match layout {
            Layout::Early => crate::early::scan(&mut scan, &source, number),
            Layout::Old => header4::scan(&mut scan, &source, number),
            Layout::New => header5::scan(&mut scan, &source, number),
        };
        let end = end.map_err(|e| match &volumes[number].path {
            Some(path) if number > 0 => e.with_path(path),
            _ => e,
        })?;
        match next_volume(&mut scan, &volumes, end, layout, &pool)? {
            Some(volume) => volumes.push(volume),
            None => break,
        }
    }

    let comment = scan.out.comment.take();
    let streams = scan.out.streams;
    let mut notes = Vec::new();
    if scan.out.locked {
        notes.push("locked");
    }
    if scan.out.recovery {
        notes.push("recovery record");
    }
    let mut contents = scan.out.finish(format.id, options);
    let mut variant = variant(layout, &contents.members).to_owned();
    for note in notes {
        variant.push_str(", ");
        variant.push_str(note);
    }
    contents.info.variant = Some(variant);
    if volumes.len() > 1 {
        contents.info.volumes = volumes.iter().filter_map(|v| v.path.clone()).collect();
    }
    if streams > 0 {
        ctx.warn(
            "skipped_streams",
            format!("{streams} alternate data streams (NTFS) are ignored"),
            None,
        );
    }

    let data = Data {
        volumes,
        members: contents.members,
        chains: contents.chains,
        keys,
        passwords: Arc::clone(&options.passwords),
        path: input.path,
        decoder_memory: ctx.limits().max_decoder_memory,
    };
    if let Some((member, encoding)) = comment {
        match data.read_text(&member, None, ctx) {
            Ok(text) => contents.info.comment = Some(decode_comment(&text, encoding, options)),
            Err(e) if e.is_cancelled() => return Err(e),
            Err(e) => ctx.warn("unreadable_comment", e.to_string(), None),
        }
    }
    for (index, member) in contents.comments {
        let entry = &mut contents.entries[index];
        match data.read_text(&member, Some(&entry.path), ctx) {
            Ok(text) => {
                let text = decode_comment(&text, CommentEncoding::Legacy, options);
                entry.meta.comment = Some(text);
            }
            Err(e) if e.is_cancelled() => return Err(e),
            Err(e) => ctx.warn("unreadable_comment", e.to_string(), Some(&entry.path)),
        }
    }
    for index in contents.unknown_targets {
        let entry = &mut contents.entries[index];
        // Do not ask for a password just to list the archive. If the headers are
        // encrypted, it is known already.
        if (!entry.encrypted || contents.info.names_encrypted)
            && let Ok(target) = data.read_text(&data.members[index], Some(&entry.path), ctx)
        {
            set_target(entry, &target);
        }
        ctx.check_cancelled()?;
    }
    let archive = Archive {
        info: contents.info,
        entries: contents.entries,
        data,
    };
    Ok(RarReader::new(Arc::new(archive), Arc::default()))
}

/// Find the volume after the last one. `None` if there is none. If it is missing
/// and that is tolerated, take the next one that is there.
fn next_volume(
    scan: &mut Scan<'_>,
    volumes: &[Volume],
    end: End,
    layout: Layout,
    pool: &Arc<FilePool>,
) -> Result<Option<Volume>> {
    let is_needed = end == End::More || scan.out.is_open();
    if end == End::Last && !is_needed {
        return Ok(None);
    }
    let open = |path: PathBuf| {
        let source = pool.source(&path)?;
        if Layout::of(&source)? != layout {
            return Err(Error::corrupt("the next volume belongs to another archive"));
        }
        let path = Some(path);
        Ok(Volume { path, source })
    };
    let last = volumes.last().and_then(|v| v.path.as_deref());
    let next = last.and_then(|path| find_next(path, scan.naming));
    let result = match &next {
        Some((path, true)) => open(path.clone()),
        _ => Err(Error::new(ErrorCode::MissingVolume, "a volume is missing")),
    };
    let error = match (result, &next) {
        (Ok(volume), _) => return Ok(Some(volume)),
        (Err(_), _) if !is_needed => return Ok(None),
        (Err(e), Some((path, _))) => e.with_path(path),
        (Err(e), None) => e,
    };
    scan.out.problem(error.clone())?;
    scan.out.close(error)?;
    let missing = next.map(|(path, _)| path);
    let later = missing
        .iter()
        .flat_map(|path| later_names(path, scan.naming));
    Ok(later
        .filter(|path| path.is_file())
        .find_map(|path| open(path).ok()))
}

/// What people call the format.
fn variant(layout: Layout, members: &[Member]) -> &'static str {
    let has = |codec| members.iter().any(|m| m.codec == Some(codec));
    let encrypted = |legacy| {
        members
            .iter()
            .any(|m| matches!(m.encryption, Encryption::Legacy(algorithm) if algorithm == legacy))
    };
    match layout {
        Layout::Early => "RAR 1.3",
        Layout::New if has(Codec::Rar70) => "RAR 7",
        Layout::New => "RAR 5",
        Layout::Old if has(Codec::Rar15) || encrypted(Legacy::Rar15) => "RAR 1.5",
        Layout::Old if has(Codec::Rar20) || encrypted(Legacy::Rar20) => "RAR 2.0",
        Layout::Old => "RAR 4",
    }
}

fn decode_comment(raw: &[u8], encoding: CommentEncoding, options: &OpenOptions) -> String {
    let text = match encoding {
        CommentEncoding::Utf8 => String::from_utf8_lossy(raw).into_owned(),
        CommentEncoding::Utf16 => {
            let (units, _) = raw.as_chunks::<2>();
            let units = units.iter().map(|unit| u16::from_le_bytes(*unit));
            char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        CommentEncoding::Legacy => {
            NameDecoder::new([raw], options.encoding, options.locale.as_deref()).decode(raw)
        }
    };
    // Some versions store a terminator or what follows it in their memory.
    let text = text.split('\0').next().unwrap_or_default();
    text.strip_prefix('\u{feff}').unwrap_or(text).to_owned()
}

fn set_target(entry: &mut Entry, raw: &[u8]) {
    if let EntryKind::Symlink { target } = &mut entry.meta.kind {
        *target = String::from_utf8_lossy(raw).into_owned();
    }
}

/// The key for the data of a file.
struct Unlocked {
    cipher: FileCipher,
    /// Needed for keyed checksums.
    keys: Option<Arc<Keys5>>,
    /// Set if there was no way to find out whether the password is correct.
    guess: Option<Password>,
}

impl Data {
    /// Text that is small and depends on nothing else, like a comment.
    fn read_text(&self, member: &Member, entry: Option<&str>, ctx: &Ctx) -> Result<Vec<u8>> {
        const MAX_TEXT: u64 = 1 << 20;
        if member.size.is_none_or(|size| size > MAX_TEXT) {
            return Err(Error::corrupt("the text is too long"));
        }
        let key = self.unlock(member, entry, ctx)?;
        let mut unpacker = Unpacker::new();
        let mut text = Vec::new();
        self.open(member, key, false, &mut unpacker, ctx)?
            .take(MAX_TEXT)
            .read_to_end(&mut text)?;
        Ok(text)
    }

    /// Get the key for a file, asking for the password if necessary.
    fn unlock(&self, member: &Member, entry: Option<&str>, ctx: &Ctx) -> Result<Option<Unlocked>> {
        let path = self.path.as_deref();
        match &member.encryption {
            Encryption::None => Ok(None),
            Encryption::Unsupported(version) => Err(Error::unsupported_method(format!(
                "the encryption of {version} is not supported"
            ))),
            Encryption::Legacy(algorithm) => self
                .passwords
                .unlock(path, entry, |password| {
                    for (index, bytes) in password.legacy_byte_candidates().iter().enumerate() {
                        ctx.check_cancelled()?;
                        let keys = self.keys.legacy(*algorithm, password, index, bytes);
                        let verdict = self.verdict(
                            &keys.verdict,
                            |method| matches!(method, Encryption::Legacy(other) if other == algorithm),
                            || keys.start(),
                            !password.as_str().is_ascii(),
                            ctx,
                        )?;
                        if verdict != Verdict::Wrong {
                            return Ok(Some(Unlocked {
                                cipher: keys.start(),
                                keys: None,
                                guess: (verdict == Verdict::Unknown).then(|| password.clone()),
                            }));
                        }
                    }
                    Ok(None)
                })
                .map(Some),
            Encryption::Aes256(crypt) => {
                let keys = self.passwords.unlock(path, entry, |password| {
                    let keys = self.keys.rar5(password, crypt.kdf, ctx)?;
                    let is_wrong = crypt.check.is_some_and(|check| check != keys.check);
                    let guess = crypt.check.is_none().then(|| password.clone());
                    Ok((!is_wrong).then_some((keys, guess)))
                });
                let (keys, guess) = keys?;
                Ok(Some(Unlocked {
                    cipher: Cbc::aes256(&keys.cipher, crypt.iv).into(),
                    keys: Some(keys),
                    guess,
                }))
            }
            Encryption::Aes128 { salt } => {
                let (keys, guess) = self.passwords.unlock(path, entry, |password| {
                    let keys = self.keys.rar3(password, *salt);
                    let verdict = if self.keys.is_trusted(password) {
                        Verdict::Right
                    } else {
                        self.verdict(
                            &keys.verdict,
                            |method| matches!(method, Encryption::Aes128 { salt: s } if s == salt),
                            || Cbc::aes128(&keys.key, keys.iv).into(),
                            false,
                            ctx,
                        )?
                    };
                    Ok(match verdict {
                        Verdict::Wrong => None,
                        Verdict::Right => Some((keys, None)),
                        Verdict::Unknown => Some((keys, Some(password.clone()))),
                    })
                })?;
                Ok(Some(Unlocked {
                    cipher: Cbc::aes128(&keys.key, keys.iv).into(),
                    keys: None,
                    guess,
                }))
            }
        }
    }

    /// RAR 1 through 4 have no password check field. Test a small member
    /// with the same encryption and salt before accepting the supplied password.
    fn verdict(
        &self,
        known: &std::sync::OnceLock<Verdict>,
        same_key: impl Fn(&Encryption) -> bool,
        cipher: impl Fn() -> FileCipher,
        check_encoding: bool,
        ctx: &Ctx,
    ) -> Result<Verdict> {
        if let Some(verdict) = known.get() {
            return Ok(*verdict);
        }
        Ok(match self.try_key(same_key, cipher, check_encoding, ctx)? {
            Some(verdict) => *known.get_or_init(|| verdict),
            None => Verdict::Unknown,
        })
    }

    /// Returns `None` if something else than the archive prevents an answer.
    fn try_key(
        &self,
        same_key: impl Fn(&Encryption) -> bool,
        cipher: impl Fn() -> FileCipher,
        check_encoding: bool,
        ctx: &Ctx,
    ) -> Result<Option<Verdict>> {
        /// Files to try before a password is considered to be wrong; one of
        /// them may be damaged.
        const SAMPLES: usize = 3;
        const MAX_SAMPLE: u64 = 16 << 20;
        let mut samples: Vec<(u64, &Member)> = Vec::with_capacity(SAMPLES);
        for (index, member) in self.members.iter().enumerate() {
            if index.is_multiple_of(1024) {
                ctx.check_cancelled()?;
            }
            let Some(size) = member.size.filter(|&size| size > 0) else {
                continue;
            };
            if !same_key(&member.encryption)
                || member.headless.is_some()
                || member.cut.is_some()
                || matches!(member.codec, Some(Codec::Unknown(_)))
                || (member.check.crc32.is_none() && member.check.short.is_none())
                || member
                    .chain
                    .is_some_and(|c| self.chains[c].members.first() != Some(&index))
            {
                continue;
            }
            let place = samples.partition_point(|&(other, _)| other <= size);
            if place < SAMPLES {
                samples.truncate(SAMPLES - 1);
                samples.insert(place, (size, member));
            }
        }
        let mut verdict = Verdict::Unknown;
        let mut is_readable = true;
        let mut unpacker = Unpacker::new();
        for (size, member) in samples {
            if size > MAX_SAMPLE && verdict == Verdict::Wrong {
                break;
            }
            let key = Unlocked {
                cipher: cipher(),
                keys: None,
                guess: None,
            };
            let data = match self.open(member, Some(key), false, &mut unpacker, ctx) {
                Ok(data) => data,
                Err(error) if error.is_cancelled() => return Err(error),
                // A bad header or a local limit says nothing about the
                // password for any of the other files.
                Err(_) => {
                    is_readable = false;
                    continue;
                }
            };
            // A legacy stored member has no markers to distinguish password
            // encodings. Read through its checksum when the limits allow it.
            // One extra read triggers verification at exactly the limit.
            let cap = if check_encoding && member.codec.is_none() {
                size.min(ctx.limits().max_total_bytes.unwrap_or(u64::MAX))
            } else {
                MAX_SAMPLE
            };
            let mut data = data.take(cap.saturating_add(1));
            match io::copy(&mut data, &mut io::sink()) {
                Ok(_) if size <= cap || member.codec.is_some() => {
                    return Ok(Some(Verdict::Right));
                }
                Ok(_) => return Ok(Some(Verdict::Unknown)),
                Err(e) => match Error::from(e) {
                    // The file itself will fail with the same error.
                    e if e.code() == ErrorCode::LimitExceeded => return Ok(None),
                    e if is_damage(&e) => verdict = Verdict::Wrong,
                    // This says nothing about the password.
                    e if e.code() == ErrorCode::Io => is_readable = false,
                    e => return Err(e),
                },
            }
        }
        Ok((is_readable || verdict == Verdict::Wrong).then_some(verdict))
    }

    /// Start to read a file. `solid` tells that the unpacker has finished with
    /// the one before.
    fn open<'a>(
        &self,
        member: &Member,
        key: Option<Unlocked>,
        solid: bool,
        unpacker: &'a mut Unpacker,
        ctx: &'a Ctx,
    ) -> Result<MemberReader<'a>> {
        if let Some(error) = &member.headless {
            return Err(error.clone());
        }
        if member.codec.is_none()
            && member.cut.is_none()
            && matches!(
                member.check.short,
                Some(crate::archive::ShortCheck::Rolling(_))
            )
            && member.size
                != member
                    .parts
                    .iter()
                    .try_fold(0u64, |total, part| total.checked_add(part.len()))
        {
            return Err(Error::corrupt("stored RAR file has inconsistent sizes"));
        }
        let (keys, guess) = match &key {
            Some(key) => (key.keys.clone(), key.guess.clone()),
            None => (None, None),
        };
        let verifier = Verifier::new(&member.check, keys.clone());
        let packed = PackedReader::new(&self.volumes, member, keys);
        let packed = match key {
            Some(key) => Packed::Encrypted(Box::new(DecryptReader::new(packed, key.cipher))),
            None => Packed::Plain(Box::new(packed)),
        };
        let content = match member.codec {
            None => Content::Stored(packed),
            Some(codec) => {
                let window = member
                    .chain
                    .map_or(member.dictionary, |c| self.chains[c].window);
                let job = Job {
                    packed,
                    codec,
                    window,
                    solid,
                    size: member.size,
                    packed_size: member.parts.iter().map(Part::len).sum(),
                };
                unpacker.start(job, ctx)?;
                Content::Packed(unpacker)
            }
        };
        Ok(MemberReader {
            content,
            ctx,
            left: member.size,
            verifier: Some(verifier),
            guess: guess.map(|password| (Arc::clone(&self.passwords), password)),
            cut: member.cut.clone(),
        })
    }
}

/// What is known about a supplied password for RAR 1 through 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Right,
    Wrong,
    Unknown,
}

/// Whether the error can be the result of decoding with wrong assumptions.
fn is_damage(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::Corrupt | ErrorCode::ChecksumMismatch | ErrorCode::Truncated
    )
}

enum Content<'a> {
    Stored(Packed),
    Packed(&'a mut Unpacker),
}

/// The unpacked data of a file.
struct MemberReader<'a> {
    content: Content<'a>,
    ctx: &'a Ctx,
    /// What is missing to the size of the file, if that is known.
    left: Option<u64>,
    /// `None` once the end has been reached.
    verifier: Option<Verifier>,
    /// A password that may be wrong.
    guess: Option<(Arc<Passwords>, Password)>,
    /// Why the end of the data is missing, if that is known.
    cut: Option<Error>,
}

impl MemberReader<'_> {
    /// Name the cause of a problem if there is something better than the
    /// problem itself.
    fn explain(&self, error: Error) -> Error {
        let damage = match &self.content {
            Content::Stored(packed) => packed.damage(),
            Content::Packed(unpacker) => unpacker.damage(),
        };
        if let Some(damage) = damage {
            return damage.clone();
        }
        let Some((passwords, password)) = &self.guess else {
            return error;
        };
        if !is_damage(&error) || self.cut.is_some() {
            return error;
        }
        if passwords.reject(password) {
            return Error::new(ErrorCode::WrongPassword, "the password is wrong");
        }
        Error::new(error.code(), "the file is damaged or the password is wrong")
    }

    fn finish(&mut self) -> Result<()> {
        let Some(verifier) = self.verifier.take() else {
            return Ok(());
        };
        if self.left.is_some_and(|left| left > 0) {
            return Err(self.explain(too_short()));
        }
        if let Some(cut) = &self.cut
            && !verifier.is_decisive()
        {
            // The checksum is missing, too. All bytes seem to be there, but they
            // may be the wrong ones.
            return Err(cut.clone());
        }
        verifier.finish().map_err(|e| self.explain(e))
    }
}

impl Read for MemberReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.verifier.is_none() {
            return Ok(0);
        }
        let left = self.left.unwrap_or(u64::MAX);
        let want = usize::try_from(left)
            .unwrap_or(usize::MAX)
            .min(buf.len())
            .min(256 << 10);
        let buf = &mut buf[..want];
        let result = match &mut self.content {
            _ if want == 0 => Ok(0),
            Content::Stored(packed) => {
                self.ctx.check_cancelled()?;
                packed.read(buf).map_err(Error::from)
            }
            Content::Packed(unpacker) => unpacker.read(buf, self.ctx),
        };
        let n = match result {
            Ok(n) => n,
            Err(error) => {
                self.verifier = None;
                return Err(self.explain(error).into());
            }
        };
        if n == 0 {
            self.finish()?;
            return Ok(0);
        }
        if let Some(left) = &mut self.left {
            *left -= n as u64;
        }
        if let Some(verifier) = &mut self.verifier {
            verifier.update(&buf[..n]);
        }
        Ok(n)
    }
}

/// How far a chain of solid files has been unpacked.
struct Progress {
    chain: usize,
    /// Number of files that were started.
    started: usize,
    /// Why later files of the chain cannot be right.
    broken: Option<Error>,
}

pub(crate) struct RarReader {
    archive: Arc<Archive>,
    progress: Option<Progress>,
    unpacker: Unpacker,
    /// Held by every reader of this archive, to know how many there are.
    presence: Arc<()>,
}

impl RarReader {
    fn new(archive: Arc<Archive>, presence: Arc<()>) -> Self {
        RarReader {
            archive,
            progress: None,
            unpacker: Unpacker::new(),
            presence,
        }
    }

    /// How many readers can work at the same time without using an unreasonable
    /// amount of memory for their windows. Each has an equal share of what there
    /// is for decoders. A file that needs more can wait for a larger share only
    /// before anything of it has been unpacked.
    fn max_readers(&self) -> u64 {
        const MAX_MEMORY: u64 = 4 << 30;
        let data = &self.archive.data;
        let windows = data.chains.iter().map(|c| c.window);
        let max = MAX_MEMORY / windows.max().unwrap_or(0).max(1);
        let codecs = data.members.iter().filter_map(|m| m.codec);
        let late = codecs.map(Codec::late_memory).max().unwrap_or(0);
        match data.decoder_memory {
            Some(memory) if late > 0 => max.min(memory / late),
            _ => max,
        }
    }

    /// Get everything out of the way that comes before a file in its chain.
    fn catch_up(&mut self, chain: usize, position: usize, ctx: &Ctx) -> Result<()> {
        let archive = Arc::clone(&self.archive);
        let is_usable = |p: &Progress| p.chain == chain && p.started <= position;
        let mut progress = self.progress.take().filter(is_usable).unwrap_or(Progress {
            chain,
            started: 0,
            broken: None,
        });
        if progress.started > 0 {
            self.finish_file(&mut progress, ctx)?;
        }
        while progress.started < position {
            let index = archive.data.chains[chain].members[progress.started];
            let member = &archive.data.members[index];
            let entry = &archive.entries[index];
            let solid = progress.started > 0;
            let result = archive
                .data
                .unlock(member, Some(&entry.path), ctx)
                .and_then(|key| {
                    let unpacker = &mut self.unpacker;
                    archive
                        .data
                        .open(member, key, solid, unpacker, ctx)
                        .map(|_| ())
                });
            match result {
                Ok(()) => self.finish_file(&mut progress, ctx)?,
                Err(e) if e.is_cancelled() => return Err(e),
                Err(e) => {
                    progress.broken.get_or_insert(e);
                }
            }
            progress.started += 1;
        }
        self.progress = Some(progress);
        Ok(())
    }

    /// Unpack the rest of a file, because the next one depends on it.
    fn finish_file(&mut self, progress: &mut Progress, ctx: &Ctx) -> Result<()> {
        self.unpacker.finish(ctx)?;
        if progress.broken.is_none() {
            progress.broken = self.unpacker.failure().cloned();
        }
        Ok(())
    }

    /// Hand a file or link to the sink.
    fn read_member(&mut self, index: usize, ctx: &Ctx, sink: &mut dyn EntrySink) -> Result<Flow> {
        let archive = Arc::clone(&self.archive);
        let entry = &archive.entries[index];
        let member = &archive.data.members[index];
        let mut solid = false;
        if let Some(chain) = member.chain {
            let members = &archive.data.chains[chain].members;
            let position = members.binary_search(&index).unwrap_or(0);
            match self.catch_up(chain, position, ctx) {
                Ok(()) => {}
                Err(e) if e.is_cancelled() => return Err(e),
                Err(e) => return deliver(sink, entry, Err(e)),
            }
            solid = position > 0;
        }
        let data = archive
            .data
            .unlock(member, Some(&entry.path), ctx)
            .and_then(|key| {
                let unpacker = &mut self.unpacker;
                archive.data.open(member, key, solid, unpacker, ctx)
            });
        let mut broken = None;
        if let Some(progress) = &mut self.progress
            && member.chain == Some(progress.chain)
        {
            broken = progress.broken.clone();
            if broken.is_none() {
                progress.broken = data.as_ref().err().cloned();
            }
            progress.started += 1;
        }
        if let EntryKind::Symlink { .. } = entry.meta.kind {
            // The target is only known now.
            const MAX_TARGET: u64 = 1 << 16;
            let mut target = Vec::new();
            let data = data.and_then(|data| {
                data.take(MAX_TARGET).read_to_end(&mut target)?;
                Ok(Box::new(io::empty()) as Box<dyn Read>)
            });
            let mut entry = entry.clone();
            set_target(&mut entry, &target);
            return deliver(sink, &entry, data);
        }
        let data: Result<Box<dyn Read + '_>> = match (data, broken) {
            (Ok(data), None) => Ok(Box::new(data)),
            (Ok(data), Some(broken)) => Ok(Box::new(DependentReader { data, broken })),
            (Err(error), Some(broken)) if is_damage(&error) => Err(broken),
            (Err(error), _) => Err(error),
        };
        deliver(sink, entry, data)
    }

    fn read_selected(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let archive = Arc::clone(&self.archive);
        for (index, entry) in archive.entries.iter().enumerate() {
            if selection.is_done_before(index) {
                break;
            }
            if !selection.contains(index) {
                continue;
            }
            ctx.check_cancelled()?;
            let has_data = match &entry.meta.kind {
                EntryKind::File => true,
                EntryKind::Symlink { target } => target.is_empty(),
                _ => false,
            };
            let flow = if has_data {
                self.read_member(index, ctx, sink)?
            } else {
                deliver(sink, entry, Ok(Box::new(io::empty())))?
            };
            if flow == Flow::Stop {
                break;
            }
        }
        Ok(())
    }
}

impl ArchiveReader for RarReader {
    fn info(&self) -> &ArchiveInfo {
        &self.archive.info
    }

    fn entries(&self) -> &[Entry] {
        &self.archive.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let result = self.read_selected(selection, ctx, sink);
        // Next time there may be the right password, more memory or a disk that works
        // again. A decoder that was cancelled can have stopped anywhere.
        let broken = self.progress.as_ref().and_then(|p| p.broken.as_ref());
        let problem = broken.or(self.unpacker.damage());
        if problem.is_some_and(|e| !is_damage(e)) || ctx.check_cancelled().is_err() {
            self.progress = None;
        }
        result
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        if Arc::strong_count(&self.presence) as u64 >= self.max_readers() {
            return None;
        }
        let archive = Arc::clone(&self.archive);
        let presence = Arc::clone(&self.presence);
        Some(Box::new(RarReader::new(archive, presence)))
    }

    fn block(&self, index: usize) -> usize {
        let data = &self.archive.data;
        let chain = data.members.get(index).and_then(|m| m.chain);
        let first = chain.and_then(|c| data.chains.get(c)?.members.first());
        first.copied().unwrap_or(index)
    }
}

/// Reads a file that depends on one that could not be unpacked.
struct DependentReader<R> {
    data: R,
    broken: Error,
}

impl<R: Read> Read for DependentReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.data.read(buf).map_err(|e| {
            let error = Error::from(e);
            let cause = if is_damage(&error) {
                self.broken.clone()
            } else {
                error
            };
            cause.into()
        })
    }
}
