//! Reading archives.

use std::{
    cell::RefCell,
    collections::BTreeSet,
    io::{self, Read},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_codecs::{winzip_aes, zipcrypto};
use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, ErrorCode, Password, Result,
    charset::NameDecoder,
    format::{FormatInfo, Input, OpenOptions},
    password::Passwords,
    reader::{ArchiveReader, EntrySink, Flow, Selection, deliver},
    source::{SharedSource, SourceExt},
    writer::RawEntry,
};
use zeroize::Zeroizing;

use crate::{
    directory::{Directory, Found, Record, find_end},
    entries::{self, mode, system},
    methods::{AesInfo, Decoder, method},
    records::{DESCRIPTOR, END, LOCAL, LOCAL_LEN, NOT_SPLIT, Parsed, flag, local_start},
    salvage,
    volumes::{self, Volumes},
    writer::RawZip,
};

/// Longest target of a symbolic link. Systems allow 4 KiB at most.
const LONGEST_LINK: u64 = 32 << 10;

/// An opened archive.
struct Zip {
    source: SharedSource,
    path: Option<PathBuf>,
    directory: Directory,
    entries: Vec<Entry>,
    info: ArchiveInfo,
    decoder: NameDecoder,
    passwords: Arc<Passwords>,
    /// Bytes of the password that worked last, as they were used.
    key: Mutex<Option<Zeroizing<Vec<u8>>>>,
    lenient: bool,
    /// Neither the list of files nor a volume is missing.
    is_whole: bool,
    /// Where the central directory begins, if there is one.
    directory_start: Option<u64>,
}

pub(crate) struct ZipReader {
    zip: Arc<Zip>,
    /// The user knows that changes make a signature invalid.
    has_warned: bool,
}

/// What was found in the files of an archive.
struct Loaded {
    volumes: Volumes,
    directory: Directory,
    end: Option<Found>,
}

pub(crate) fn open(
    format: &'static FormatInfo,
    input: Input,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<ZipReader> {
    let loaded = match load(&input, ctx) {
        Err(e) if options.lenient && !e.is_fatal() => {
            let volumes = volumes_without_end(&input)?;
            let directory = salvage::scan(&volumes.source, ctx)?;
            if directory.records.is_empty() {
                return Err(e);
            }
            Loaded {
                volumes,
                directory,
                end: None,
            }
        }
        result => result?,
    };
    let Loaded {
        volumes,
        directory,
        end,
    } = loaded;
    if let [first, others @ ..] = &*volumes.missing {
        let mut message = volumes::missing(first).message().to_owned();
        if !others.is_empty() {
            message += &format!(", and {} more", others.len());
        }
        ctx.warn("missing_volume", message, None);
    }
    if let Some(end) = &end
        && end.trailing > 0
    {
        let message = format!("{} bytes behind the archive are ignored", end.trailing);
        ctx.warn("trailing_data", message, None);
    }

    let listing = entries::describe(&directory, options);
    let comment = end.as_ref().map_or(&[][..], |end| &end.comment);
    let directory_start = match &end {
        Some(end) => end
            .locate(&volumes.source, &volumes.starts)?
            .map(|location| location.position),
        None => None,
    };
    let mut zip = Zip {
        info: ArchiveInfo {
            format: format.id.to_owned(),
            variant: end
                .as_ref()
                .is_some_and(|end| end.zip64)
                .then(|| "ZIP64".to_owned()),
            comment: (!comment.is_empty()).then(|| decode_comment(comment, &listing, options)),
            encrypted: directory.records.iter().any(|r| r.header.is_encrypted()),
            name_encoding: listing.guessed.then(|| listing.decoder.code_page().label()),
            sfx_offset: if volumes.starts.len() == 1 {
                program_len(&volumes.source, &directory, directory_start)?
            } else {
                0
            },
            volumes: volumes.paths,
            damaged: end.is_none(),
            trailing_data: end.as_ref().is_some_and(|end| end.has_data_behind),
            ..ArchiveInfo::default()
        },
        source: volumes.source,
        path: input.path,
        directory,
        entries: listing.entries,
        decoder: listing.decoder,
        passwords: Arc::clone(&options.passwords),
        key: Mutex::default(),
        lenient: options.lenient,
        is_whole: end.is_some() && volumes.missing.is_empty(),
        directory_start,
    };
    zip.resolve_links(ctx)?;
    Ok(ZipReader {
        zip: Arc::new(zip),
        has_warned: false,
    })
}

fn load(input: &Input, ctx: &Ctx) -> Result<Loaded> {
    let path = input.path.as_deref();
    let mut volumes = Volumes::single(Arc::clone(&input.source));
    let mut end = find_end(&volumes.source, &volumes.starts)?;
    if let Some(found) = &end
        && found.end.volume > 0
    {
        let count = found.end.volume.saturating_add(1);
        let set = path.map(|path| Volumes::ending_with(path, count));
        volumes = match set.transpose()?.flatten() {
            Some(set) => set,
            None => Volumes::only_last(Arc::clone(&input.source), count.min(1 << 16)),
        };
        end = find_end(&volumes.source, &volumes.starts)?;
    } else if end.is_none()
        && let Some(set) = path.map(Volumes::starting_with).transpose()?.flatten()
    {
        end = find_end(&set.source, &set.starts)?;
        volumes = set;
    }
    let Some(found) = end else {
        if let Some((_, last)) = path.map(Volumes::without_last).transpose()?.flatten() {
            return Err(volumes::missing(&last));
        }
        return Err(Error::truncated(
            "the list of files at the end of the archive is missing",
        ));
    };
    Ok(Loaded {
        directory: Directory::read(&volumes, &found, ctx)?,
        volumes,
        end: Some(found),
    })
}

/// The files to search for entries if the regular way fails.
fn volumes_without_end(input: &Input) -> Result<Volumes> {
    let Some(path) = &input.path else {
        return Ok(Volumes::single(Arc::clone(&input.source)));
    };
    if let Some((set, _)) = Volumes::without_last(path)? {
        return Ok(set);
    }
    let set = Volumes::starting_with(path)?;
    Ok(set.unwrap_or_else(|| Volumes::single(Arc::clone(&input.source))))
}

fn decode_comment(raw: &[u8], listing: &entries::Listing, options: &OpenOptions) -> String {
    if let Ok(text) = std::str::from_utf8(raw) {
        return text.to_owned();
    }
    let decoder = if listing.guessed {
        listing.decoder
    } else {
        NameDecoder::new([raw], options.encoding, options.locale.as_deref())
    };
    decoder.decode(raw)
}

/// Length of what stands in front of the archive.
fn program_len(source: &SharedSource, directory: &Directory, start: Option<u64>) -> Result<u64> {
    let head = source.read_up_to_at(0, 4)?;
    if [LOCAL, DESCRIPTOR, NOT_SPLIT, END]
        .iter()
        .any(|s| head == s)
    {
        return Ok(0);
    }
    let first = directory.records.iter().filter_map(|r| r.position).min();
    Ok(first.or(start).unwrap_or(0))
}

/// Where the data of an entry is.
struct Located {
    start: u64,
    /// The extra fields of the local header.
    extra: Vec<u8>,
    /// Number of bytes behind the data that belong to nothing.
    stray: u64,
}

impl Zip {
    fn record(&self, index: usize) -> Result<&Record> {
        let record = self.directory.records.get(index);
        record.ok_or_else(|| Error::internal("no such entry"))
    }

    /// Find the data of an entry behind its local header. That header has to agree with
    /// the central directory: archives in which they differ show different content to
    /// different programs, for example to a virus scanner.
    fn locate(&self, index: usize, ctx: &Ctx) -> Result<Located> {
        let record = self.record(index)?;
        let header = &record.header;
        let Some(position) = record.position else {
            return Err(if header.volume > 0 {
                Error::new(
                    ErrorCode::MissingVolume,
                    "it is in a volume that is missing",
                )
            } else {
                Error::corrupt("the data of the file is missing")
            });
        };
        if record.is_shared && !self.lenient {
            return Err(Error::corrupt("another file claims the same data"));
        }
        let name = self.directory.name(record);
        // Mostly one attempt is enough. It fails if what follows is in a volume that is
        // missing.
        let mut bytes = (self.source)
            .read_up_to_at(position, LOCAL_LEN + name.len() + 64)
            .or_else(|_| self.source.read_up_to_at(position, LOCAL_LEN))?;
        // A complete directory tells us exactly where this header belongs.
        // Only repair the signature if the two records otherwise agree.
        let repair = self.lenient
            && self.is_whole
            && !record.is_shared
            && !header.is_encrypted()
            && !header.has(flag::MASKED)
            && bytes.first_chunk::<4>().is_some_and(|magic| {
                magic.iter().zip(LOCAL).filter(|(a, b)| **a != *b).count() == 1
            });
        if repair && let Some(magic) = bytes.first_chunk_mut() {
            *magic = LOCAL;
        }
        let Some((_, lengths)) = local_start(&bytes) else {
            return Err(if bytes.len() < LOCAL_LEN {
                Error::truncated("the archive ends before the file")
            } else {
                Error::corrupt("the header in front of the data is missing")
            });
        };
        let len = LOCAL_LEN + lengths[0] + lengths[1];
        if bytes.len() < len {
            let extra = self
                .source
                .read_vec_at(position + bytes.len() as u64, len - bytes.len())?;
            bytes.extend(extra);
        }
        let Some(local) = Parsed::local(&bytes) else {
            return Err(Error::truncated("the archive ends before the file"));
        };
        if !self.info.damaged && !header.has(flag::MASKED) {
            if local.header.method != header.method {
                return Err(Error::corrupt(
                    "the method in front of the data is not the one in the list of files",
                ));
            }
            if local.header.is_encrypted() != header.is_encrypted() {
                return Err(Error::corrupt(
                    "only one of two headers says that the file is encrypted",
                ));
            }
            let sizes = |h: &crate::records::Header| (h.crc, h.packed, h.size);
            if repair {
                let matching_sizes = sizes(&local.header) == sizes(header)
                    || (header.has(flag::DESCRIPTOR) && sizes(&local.header) == (0, 0, 0));
                let available = record
                    .limit
                    .saturating_sub(position)
                    .checked_sub(len as u64);
                if local.name != name
                    || local.header.flags != header.flags
                    || !matching_sizes
                    || available.is_none_or(|n| header.packed > n)
                {
                    return Err(Error::corrupt(
                        "the damaged local header does not match the directory",
                    ));
                }
                ctx.warn(
                    "header_mismatch",
                    "recovered a damaged local header signature using the central directory",
                    Some(&self.entries[index].path),
                );
            }
            let differs = if local.name != name {
                Some("name")
            } else if !local.header.has(flag::DESCRIPTOR)
                && !record.truncated_sizes
                && sizes(&local.header) != sizes(header)
            {
                Some("size or checksum")
            } else {
                None
            };
            if let Some(what) = differs {
                let message = format!("the {what} in front of the data is a different one");
                ctx.warn("header_mismatch", message, Some(&self.entries[index].path));
            }
        }
        let start = position + len as u64;
        let end = start.saturating_add(header.packed);
        if !self.lenient && end > record.limit {
            return Err(Error::corrupt("its data reaches into another file"));
        }
        let behind = record.limit.saturating_sub(end);
        // Some writers announce it in only one of the headers.
        let has_descriptor = header.has(flag::DESCRIPTOR) || local.header.has(flag::DESCRIPTOR);
        let is_descriptor = has_descriptor && matches!(behind, 12 | 16 | 20 | 24);
        Ok(Located {
            start,
            extra: local.extra.to_vec(),
            stray: if is_descriptor { 0 } else { behind },
        })
    }

    /// The unpacked data of an entry, and the number of stray bytes behind it.
    fn open<'a>(&'a self, index: usize, ctx: &'a Ctx) -> Result<(EntryReader<'a>, u64)> {
        let Located { start, stray, .. } = self.locate(index, ctx)?;
        let lock = self.lock(index, start)?;
        let key = match &lock {
            None => None,
            Some(lock) => {
                let path = self.path.as_deref();
                let entry = Some(&*self.entries[index].path);
                let verified = self.passwords.verified();
                Some(self.passwords.unlock(path, entry, |p| {
                    let is_verified = verified.as_ref() == Some(p);
                    let key = self.key_for(index, lock, p, is_verified, ctx)?;
                    Ok(key.map(|key| (key, Some(p.clone()))))
                })?)
            }
        };
        Ok((self.data(index, start, lock, key, ctx)?, stray))
    }

    /// Put together what turns the stored bytes into the content of a file.
    fn data<'a>(
        &'a self,
        index: usize,
        start: u64,
        lock: Option<Lock>,
        key: Option<(Key, Option<Password>)>,
        ctx: &'a Ctx,
    ) -> Result<EntryReader<'a>> {
        let record = self.record(index)?;
        let header = &record.header;
        let aes = AesInfo::of(header, self.directory.extra(record));
        let overhead = lock.as_ref().map_or(0, Lock::overhead);
        let packed = header
            .packed
            .checked_sub(overhead)
            .ok_or_else(|| Error::corrupt("the encrypted data is shorter than its header"))?;
        let begin = lock.as_ref().map_or(0, |lock| lock.header().len() as u64);
        let stored = self
            .source
            .cursor_at(start.saturating_add(begin), header.packed - begin);
        let (key, password) = key.unzip();
        let input: Box<dyn Read> = match key {
            None => Box::new(stored),
            Some(Key::ZipCrypto(keys)) => Box::new(zipcrypto::DecryptReader::new(stored, keys)),
            Some(Key::Aes(keys)) => Box::new(winzip_aes::DecryptReader::new(stored, packed, *keys)),
        };
        let input = Tap(Rc::new(RefCell::new(input)));
        let size = (!record.unverified).then_some(header.size);
        let decoder = Decoder::new(
            aes.map_or(header.method, |aes| aes.method),
            header.flags,
            input.clone(),
            size.filter(|_| !record.truncated_sizes),
            ctx.limits(),
        )?;
        Ok(EntryReader {
            decoder,
            input,
            packed,
            size,
            truncated_size: record.truncated_sizes,
            crc: self.entries[index]
                .crc32
                .map(|crc| (crc, crc32fast::Hasher::new())),
            seen: 0,
            finished: false,
            weak_password: password.flatten().filter(|_| aes.is_none()),
            zip: self,
            path: &self.entries[index].path,
            ctx,
        })
    }

    /// What a password for the entry has to fit. `None` if it is not encrypted.
    fn lock(&self, index: usize, start: u64) -> Result<Option<Lock>> {
        let record = self.record(index)?;
        let header = &record.header;
        if !header.is_encrypted() {
            return Ok(None);
        }
        if header.has(flag::STRONG) {
            return Err(Error::unsupported_method(
                "the file is encrypted with PKWARE's strong encryption (SecureZIP)",
            ));
        }
        if header.method == method::AES {
            let area = self.directory.extra(record);
            let Some(info) = AesInfo::of(header, area) else {
                return Err(Error::corrupt("the kind of AES encryption is not stated"));
            };
            let head = self.source.read_vec_at(start, info.key_size.header_len())?;
            return Ok(Some(Lock::Aes(info.key_size, head)));
        }
        let mut head = [0; zipcrypto::HEADER_LEN];
        self.source.read_exact_at(start, &mut head)?;
        // Programs that write the CRC behind the data check against the time instead,
        // but not all of them.
        let mut checks = vec![(header.crc >> 24) as u8];
        if header.has(flag::DESCRIPTOR) {
            checks.push((header.time >> 8) as u8);
        }
        Ok(Some(Lock::ZipCrypto(head, checks)))
    }

    /// The key that follows from a password, if it is the right one. A password that is
    /// `verified` was the right one for another file.
    fn key_for(
        &self,
        index: usize,
        lock: &Lock,
        password: &Password,
        verified: bool,
        ctx: &Ctx,
    ) -> Result<Option<Key>> {
        // The code page in which the password was typed is unknown, but most likely
        // the same for the whole archive.
        let mut candidates = password.legacy_byte_candidates();
        let known = self
            .key
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        candidates.sort_by_key(|bytes| Some(bytes) != known.as_ref());
        for bytes in candidates {
            let key = match lock {
                Lock::Aes(size, head) => {
                    winzip_aes::Keys::open(&bytes, head, *size, winzip_aes::aes)
                        .map(|keys| Key::Aes(Box::new(keys)))
                }
                Lock::ZipCrypto(head, checks) => {
                    let keys = checks
                        .iter()
                        .find_map(|&check| zipcrypto::Keys::open(&bytes, head, check));
                    match keys {
                        Some(keys) if verified || self.is_plausible(index, lock, &keys, ctx)? => {
                            Some(Key::ZipCrypto(keys))
                        }
                        _ => None,
                    }
                }
            };
            if key.is_some() {
                *self.key.lock().unwrap_or_else(PoisonError::into_inner) = Some(bytes);
                return Ok(key);
            }
        }
        Ok(None)
    }

    /// One in 256 wrong passwords passes the test of ZipCrypto. The garbage they give
    /// is not what a decoder accepts for long, or its checksum is wrong.
    fn is_plausible(
        &self,
        index: usize,
        lock: &Lock,
        keys: &zipcrypto::Keys,
        ctx: &Ctx,
    ) -> Result<bool> {
        const ENOUGH: u64 = 256 << 10;
        let quiet = ctx.quiet_child();
        let start = self.locate(index, &quiet)?.start;
        let key = Key::ZipCrypto(keys.clone());
        let garbage = |e: &Error| {
            matches!(
                e.code(),
                ErrorCode::Corrupt | ErrorCode::Truncated | ErrorCode::ChecksumMismatch
            )
        };
        let data = match self.data(index, start, Some(lock.clone()), Some((key, None)), &quiet) {
            Ok(data) => data,
            Err(e) => return Ok(!garbage(&e)),
        };
        match io::copy(&mut data.take(ENOUGH), &mut io::sink()) {
            Ok(_) => Ok(true),
            Err(e) => {
                let e = Error::from(e);
                if e.is_cancelled() {
                    return Err(e);
                }
                Ok(!garbage(&e))
            }
        }
    }

    fn is_link(&self, index: usize) -> bool {
        self.directory.records.get(index).is_some_and(|record| {
            let header = &record.header;
            matches!(header.system(), system::UNIX | system::MACOS)
                && header.external >> 16 & mode::TYPE == mode::LINK
                && header.size <= LONGEST_LINK
                && !self.directory.name(record).ends_with(b"/")
        })
    }

    /// The data of a symbolic link is its target. Those that are encrypted can only be
    /// read once the password is known, and until then they look like files.
    fn resolve_links(&mut self, ctx: &Ctx) -> Result<()> {
        let quiet = ctx.quiet_child();
        for index in 0..self.entries.len() {
            if !self.is_link(index) {
                continue;
            }
            ctx.check_cancelled()?;
            let target = self.locate(index, &quiet).and_then(|located| {
                let lock = self.lock(index, located.start)?;
                let key = match (&lock, self.passwords.current()) {
                    (None, _) => None,
                    (Some(_), None) => return Ok(None),
                    (Some(lock), Some(password)) => {
                        match self.key_for(index, lock, &password, false, &quiet)? {
                            Some(key) => Some((key, Some(password))),
                            None => return Ok(None),
                        }
                    }
                };
                let data = self.data(index, located.start, lock, key, &quiet)?;
                self.link_target(data).map(Some)
            });
            // An unreadable one stays a file, so that reading it tells what is wrong.
            if let Ok(Some(target)) = target {
                self.entries[index].meta.kind = EntryKind::Symlink { target };
            }
        }
        Ok(())
    }

    fn link_target(&self, data: EntryReader<'_>) -> Result<String> {
        let mut target = Vec::new();
        data.take(LONGEST_LINK + 1).read_to_end(&mut target)?;
        Ok(match String::from_utf8(target) {
            Ok(text) => text,
            Err(e) => self.decoder.decode(e.as_bytes()),
        })
    }

    /// Whether something in the archive vouches for its content.
    fn is_signed(&self) -> Result<bool> {
        let vouches = |path: &str| {
            let path = path.to_ascii_uppercase();
            path.starts_with("_XMLSIGNATURES/")
                || path == "META-INF/DOCUMENTSIGNATURES.XML"
                || path
                    .strip_prefix("META-INF/")
                    .is_some_and(|name| name.ends_with(".SF") && !name.contains('/'))
        };
        Ok(
            self.entries.iter().any(|entry| vouches(&entry.path))
                || self.has_android_signature()?,
        )
    }

    /// Android puts its signature between the last file and the central directory.
    fn has_android_signature(&self) -> Result<bool> {
        const APK: &[u8] = b"APK Sig Block 42";
        let place = self
            .directory_start
            .and_then(|at| at.checked_sub(APK.len() as u64));
        Ok(match place {
            Some(at) => self.source.read_up_to_at(at, APK.len())? == APK,
            None => false,
        })
    }

    /// Number of bytes in front of the first entry that are not known to be a program.
    fn stray_in_front(&self) -> u64 {
        let positions = self.directory.records.iter().filter_map(|r| r.position);
        let first = positions.min().or(self.directory_start).unwrap_or(0);
        // A split archive begins with a mark of four bytes.
        if first > 4 && self.info.sfx_offset == 0 {
            first
        } else {
            0
        }
    }

    /// What a writer needs to take over an entry as it is. `None` if that is not
    /// possible.
    fn raw(&self, entry: &Entry, ctx: &Ctx) -> Option<RawZip> {
        let record = self.record(entry.index).ok()?;
        let header = record.header;
        if record.unverified || header.has(flag::MASKED) || entry.size.is_none() {
            return None;
        }
        // Deflate makes data at most 1,032 times smaller.
        let largest = header.packed.saturating_mul(1032);
        if record.truncated_sizes && largest >= header.size + (1 << 32) {
            return None;
        }
        let located = self.locate(entry.index, ctx).ok()?;
        Some(RawZip {
            header,
            name: self.directory.name(record).to_vec(),
            comment: self.directory.comment(record).to_vec(),
            central: self.directory.extra(record).to_vec(),
            local: located.extra,
            position: located.start,
            data: self.source.slice(located.start, header.packed).ok()?,
            entry: entry.clone(),
        })
    }
}

/// The encryption of an entry: what is in front of its data.
#[derive(Clone)]
enum Lock {
    /// The encrypted header, and which values its last byte may have.
    ZipCrypto([u8; zipcrypto::HEADER_LEN], Vec<u8>),
    /// Salt and verifier.
    Aes(winzip_aes::KeySize, Vec<u8>),
}

impl Lock {
    fn header(&self) -> &[u8] {
        match self {
            Lock::ZipCrypto(head, _) => head,
            Lock::Aes(_, head) => head,
        }
    }

    /// Bytes by which the encryption makes data longer.
    fn overhead(&self) -> u64 {
        match self {
            Lock::ZipCrypto(head, _) => head.len() as u64,
            Lock::Aes(size, _) => size.overhead() as u64,
        }
    }
}

enum Key {
    ZipCrypto(zipcrypto::Keys),
    Aes(Box<winzip_aes::Keys>),
}

/// The input of a decoder, of which the rest can be read when the decoder is done.
#[derive(Clone)]
struct Tap<'a>(Rc<RefCell<Box<dyn Read + 'a>>>);

impl Read for Tap<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.borrow_mut().read(buf)
    }
}

/// The content of a file. Reports at the end if it is not what was packed.
struct EntryReader<'a> {
    decoder: Decoder<'a, Tap<'a>>,
    input: Tap<'a>,
    /// Length of the packed data without encryption.
    packed: u64,
    size: Option<u64>,
    /// The size is right only in the lower 32 bits.
    truncated_size: bool,
    crc: Option<(u32, crc32fast::Hasher)>,
    seen: u64,
    finished: bool,
    /// The password, if it could not be verified reliably.
    weak_password: Option<Password>,
    zip: &'a Zip,
    path: &'a str,
    ctx: &'a Ctx,
}

impl EntryReader<'_> {
    fn finish(&mut self) -> Result<()> {
        // The authentication code of encrypted data is behind the last byte.
        let mut buf = [0; 4096];
        while self.input.read(&mut buf)? > 0 {
            self.ctx.check_cancelled()?;
        }
        if let Some(size) = self.size {
            let seen = if self.truncated_size {
                self.seen & u64::from(u32::MAX)
            } else {
                self.seen
            };
            if seen != size {
                return Err(Error::truncated(format!(
                    "the file ends after {} of {size} bytes",
                    self.seen
                )));
            }
        }
        if let Some((expected, crc)) = self.crc.take() {
            let actual = crc.finalize();
            if actual != expected {
                return Err(Error::checksum(format!(
                    "CRC-32 is {actual:08x} but should be {expected:08x}"
                )));
            }
        }
        if self
            .decoder
            .consumed()
            .is_some_and(|used| used < self.packed)
        {
            let message = "there is unknown data behind the content of the file";
            self.ctx.warn("hidden_data", message, Some(self.path));
        }
        Ok(())
    }

    fn next(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n = self.decoder.read(buf)?;
        self.seen += n as u64;
        if n == 0 {
            self.finished = true;
            self.finish()?;
        } else if !self.truncated_size && self.size.is_some_and(|size| self.seen > size) {
            return Err(Error::corrupt("the file is larger than the archive says"));
        }
        if let Some((_, crc)) = &mut self.crc {
            crc.update(&buf[..n]);
        }
        Ok(n)
    }
}

impl Read for EntryReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.finished || buf.is_empty() {
            return Ok(0);
        }
        self.next(buf).map_err(|e| {
            if e.code() == ErrorCode::Cancelled {
                return e.into();
            }
            self.finished = true;
            // Garbage can also mean that a saved password was tried and is not the
            // right one, although it passed the test.
            match self.weak_password.take() {
                Some(password) if self.zip.passwords.reject(&password) => {
                    Error::new(ErrorCode::PasswordRequired, "a password is required")
                        .with_entry(self.path)
                        .into()
                }
                _ => e.into(),
            }
        })
    }
}

impl ArchiveReader for ZipReader {
    fn info(&self) -> &ArchiveInfo {
        &self.zip.info
    }

    fn entries(&self) -> &[Entry] {
        &self.zip.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let zip = &*self.zip;
        let chosen: Box<dyn Iterator<Item = &Entry>> = match selection {
            Selection::All => Box::new(zip.entries.iter()),
            Selection::Indices(set) => Box::new(set.iter().filter_map(|&i| zip.entries.get(i))),
        };
        // Files that are there but not in the list can only be noticed when everything
        // is read.
        let is_complete = matches!(selection, Selection::All) && zip.is_whole;
        let mut stray = zip.stray_in_front();
        for entry in chosen {
            ctx.check_cancelled()?;
            if !entry.is_file() {
                if is_complete && let Ok(located) = zip.locate(entry.index, ctx) {
                    stray += located.stray;
                }
                if deliver(sink, entry, Ok(Box::new(io::empty())))? == Flow::Stop {
                    return Ok(());
                }
                continue;
            }
            let data = zip.open(entry.index, ctx).map(|(data, behind)| {
                stray += behind;
                data
            });
            let flow = if zip.is_link(entry.index) {
                // Now that the password is known the target can be read.
                match data.and_then(|data| zip.link_target(data)) {
                    Ok(target) => {
                        let mut link = entry.clone();
                        link.meta.kind = EntryKind::Symlink { target };
                        deliver(sink, &link, Ok(Box::new(io::empty())))?
                    }
                    Err(e) => deliver(sink, entry, Err(e))?,
                }
            } else {
                deliver(
                    sink,
                    entry,
                    data.map(|data| Box::new(data) as Box<dyn Read>),
                )?
            };
            if flow == Flow::Stop {
                return Ok(());
            }
        }
        if is_complete && stray > 0 && !zip.has_android_signature()? {
            let message = format!("{stray} bytes in the archive do not belong to any file");
            ctx.warn("hidden_data", message, None);
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(ZipReader {
            zip: Arc::clone(&self.zip),
            has_warned: self.has_warned,
        }))
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        let zip = &*self.zip;
        if !std::mem::replace(&mut self.has_warned, true) && zip.is_signed()? {
            ctx.warn(
                "signature_invalid",
                "the archive is signed, and changing it makes the signature invalid",
                None,
            );
        }
        let mut rest = BTreeSet::new();
        for entry in zip.entries.iter().filter(|e| keep.contains(e.index)) {
            ctx.check_cancelled()?;
            let Some(raw) = zip.raw(entry, ctx) else {
                rest.insert(entry.index);
                continue;
            };
            let raw = RawEntry {
                format: crate::FAMILY,
                size: entry.size,
                payload: Box::new(raw),
            };
            sink(entry, raw)?;
        }
        Ok(Selection::Indices(rest))
    }
}
