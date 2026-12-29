//! The container format of RAR 5 and 7.
//!
//! An archive is a sequence of blocks. Most numbers are of variable length
//! (`vint`: seven bits per byte, the lowest first, the top bit is set in all bytes
//! but the last); others are little-endian.
//!
//! ```text
//! crc32 u32 | size vint | type vint | flags vint |
//! [size of the extra area vint: flag 1] | [size of the data vint: flag 2] |
//! fields depending on the type | extra area | data
//! ```
//!
//! `size` counts from `type` to the end of the extra area, and the checksum
//! covers everything from `size` to there. Flags 8 and 0x10 mean that the data
//! is continued from the previous volume and in the next one.
//!
//! The extra area is a list of records: `size vint | type vint | data`, where
//! `size` includes the type. Unknown blocks and records are skipped.
//!
//! | Type | Block           | Fields                                              |
//! |------|-----------------|-----------------------------------------------------|
//! | 1    | main header     | flags vint, [number of the volume vint: flag 2]     |
//! | 2, 3 | file, service   | see below                                           |
//! | 4    | encryption      | version vint, flags vint, rounds u8, salt (16), [password check (12): flag 1] |
//! | 5    | end of archive  | flags vint: 1 there is another volume               |
//!
//! **Main header.** Flags: 1 volume, 2 has a number (missing in the first
//! volume, 1 in the second), 4 solid, 8 recovery record, 0x10 locked.
//!
//! **Files and service data:**
//!
//! ```text
//! flags vint | unpacked size vint | attributes vint | [mtime u32: flag 2] |
//! [crc32 u32: flag 4] | compression vint | system vint |
//! name length vint | name in UTF-8
//! ```
//!
//! Flag 1 marks a directory and flag 8 an unknown size. The system is 0 for
//! Windows and 1 for Unix; it decides whether the attributes are those of Windows
//! or a Unix mode. Of `compression`, bits 0 to 5 are the version of the algorithm
//! (0: RAR 5, 1: RAR 7), bit 6 says that the file continues a solid chain, bits 7
//! to 9 are the method (0 store, 5 best). The dictionary is 128 KiB << n with n in
//! bits 10 to 13; for version 1, n is one bit longer, bits 15 to 19 add as many
//! 32nds of the size, and bit 20 says that the data still has the format of
//! version 0.
//!
//! Records in the extra area of files:
//!
//! | Type | Content |
//! |------|---------|
//! | 1 | encryption: version vint, flags vint (1 password check, 2 keyed checksums), rounds u8, salt (16), iv (16), [password check (12)] |
//! | 2 | hash: type vint (0 BLAKE2sp), digest (32) |
//! | 3 | times: flags vint (1 Unix format, 2 modified, 4 created, 8 accessed, 0x10 nanoseconds), then u32 seconds or u64 FILETIME for each, then a u32 of nanoseconds for each |
//! | 4 | version of the file: flags vint, number vint |
//! | 5 | link: type vint (1 Unix symlink, 2 Windows symlink, 3 junction, 4 hard link, 5 copy of another file), flags vint (1 directory), counted target; 2 and 3 can have backslashes in it |
//! | 6 | Unix owner: flags vint (1 user, 2 group, 4 uid, 8 gid), then counted names and numbers |
//!
//! If a file goes on in another volume, its checksums are those of the packed
//! data in this volume; only the last part has the checksums of the file.
//!
//! Unix names that are not valid UTF-8 have their odd bytes mapped to U+E080 to
//! U+E0FF, and U+FFFE somewhere in the name tells that this was done.
//!
//! **Service data** is named `CMT` (comment in UTF-8), `QO` (copies of headers for
//! quick opening; ignored, because a second list could contradict the first),
//! `RR` (recovery record), `STM` (NTFS stream), `ACL`.
//!
//! **Encrypted headers.** If the first block has type 4, every following header
//! is padded to a multiple of 16 bytes, encrypted on its own and preceded by its
//! initialisation vector (16 bytes).
//!
//! The facts come from <https://www.rarlab.com/technote.htm>.

use std::sync::Arc;

use babydeer_core::{
    EntryKind, Error, ErrorCode, Metadata, Result,
    source::SharedSource,
    time::{self, Timestamp},
};
use zeroize::Zeroizing;

use crate::{
    archive::{
        Check, Codec, CommentEncoding, Crypt5, Encryption, FileHeader, Link, LinkKind, Member,
        Part, Text,
    },
    crypto::{Cbc, Kdf5, Keys5, password_check},
    fields::Fields,
    headers::{End, HeaderSource, Scan},
    volume::Naming,
};

const MAIN: u64 = 1;
const FILE: u64 = 2;
const SERVICE: u64 = 3;
const ENCRYPTION: u64 = 4;
const END: u64 = 5;

const HAS_EXTRA: u64 = 0x01;
const HAS_DATA: u64 = 0x02;
const SPLIT_BEFORE: u64 = 0x08;
const SPLIT_AFTER: u64 = 0x10;

const MAIN_VOLUME: u64 = 0x01;
const MAIN_NUMBER: u64 = 0x02;
const MAIN_SOLID: u64 = 0x04;
const MAIN_RECOVERY: u64 = 0x08;
const MAIN_LOCKED: u64 = 0x10;

const FILE_DIRECTORY: u64 = 0x01;
const FILE_TIME: u64 = 0x02;
const FILE_CRC: u64 = 0x04;
const FILE_UNKNOWN_SIZE: u64 = 0x08;

const RECORD_ENCRYPTION: u64 = 1;
const RECORD_HASH: u64 = 2;
const RECORD_TIMES: u64 = 3;
const RECORD_VERSION: u64 = 4;
const RECORD_LINK: u64 = 5;
const RECORD_OWNER: u64 = 6;

const SYSTEM_WINDOWS: u64 = 0;
const SYSTEM_UNIX: u64 = 1;

const END_MORE: u64 = 1;

/// Length of the signature.
const MARKER: u64 = 8;
const CRC: usize = 4;
/// Three bytes are enough for the largest header.
const MAX_SIZE_LEN: usize = 3;
const MAX_HEADER: usize = 2 << 20;

/// A header without checksum and size, and the place of its data.
struct Block {
    header: Zeroizing<Vec<u8>>,
    kind: u64,
    flags: u64,
    /// Start of the fields depending on the type.
    fields: usize,
    extra_size: usize,
    /// Where the header ends and the data begins.
    end: u64,
    data_size: u64,
    is_intact: bool,
}

impl Block {
    /// `header` includes the checksum and the size.
    fn new(header: Zeroizing<Vec<u8>>, end: u64) -> Result<Self> {
        let mut fields = Fields::new(&header);
        let crc = fields.u32()?;
        let is_intact = crc32fast::hash(fields.rest()) == crc;
        let size = fields.vint()?;
        if size != fields.len() as u64 {
            return Err(Error::corrupt("a header is damaged"));
        }
        let kind = fields.vint()?;
        let flags = fields.vint()?;
        let extra_size = match flags & HAS_EXTRA {
            0 => 0,
            _ => fields.vint()?,
        };
        let data_size = match flags & HAS_DATA {
            0 => 0,
            _ => fields.vint()?,
        };
        let extra_size = usize::try_from(extra_size)
            .ok()
            .filter(|&size| size <= fields.len())
            .ok_or_else(|| Error::corrupt("the extra area is larger than the header"))?;
        Ok(Block {
            kind,
            flags,
            fields: header.len() - fields.len(),
            extra_size,
            end,
            data_size,
            is_intact,
            header,
        })
    }

    /// The fields depending on the type.
    fn fields(&self) -> Fields<'_> {
        let end = self.header.len() - self.extra_size;
        Fields::new(self.header.get(self.fields..end).unwrap_or_default())
    }

    /// Type and content of the records in the extra area.
    fn records(&self) -> impl Iterator<Item = Result<(u64, Fields<'_>)>> {
        let start = self.header.len() - self.extra_size;
        let mut extra = Fields::new(self.header.get(start..).unwrap_or_default());
        std::iter::from_fn(move || {
            if extra.is_empty() {
                return None;
            }
            let record = extra.counted().and_then(|record| {
                let mut record = Fields::new(record);
                Ok((record.vint()?, record))
            });
            if record.is_err() {
                extra = Fields::new(&[]);
            }
            Some(record)
        })
    }

    /// Where the next block should be.
    fn next(&self) -> u64 {
        self.end.saturating_add(self.data_size)
    }
}

/// Whether the main header, with which `archive` begins, is that of a volume.
/// `None` if there is another header.
pub(crate) fn is_volume(archive: &[u8]) -> Option<bool> {
    let mut fields = Fields::new(archive);
    fields.u32().ok()?;
    fields.vint().ok()?;
    let kind = fields.vint().ok()?;
    let flags = fields.vint().ok()?;
    for _ in 0..(flags & (HAS_EXTRA | HAS_DATA)).count_ones() {
        fields.vint().ok()?;
    }
    let flags = fields.vint().ok()?;
    (kind == MAIN).then_some(flags & MAIN_VOLUME != 0)
}

/// Read the headers of one volume.
pub(crate) fn scan(scan: &mut Scan<'_>, source: &SharedSource, volume: usize) -> Result<End> {
    let mut input = HeaderSource::new(source);
    let mut at = MARKER;
    let mut keys: Option<Arc<Keys5>> = None;
    let mut is_volume = false;
    let mut has_main = false;
    let mut check_copy = scan.options.lenient;
    scan.naming = Naming::Numbered;

    while at < input.size() {
        scan.ctx.check_cancelled()?;
        let block = match &keys {
            None => read_plain(&mut input, at),
            Some(keys) => read_encrypted(&mut input, at, keys),
        };
        if !block.as_ref().is_ok_and(|b| b.is_intact) {
            let error = block.as_ref().err().cloned();
            let error = error.unwrap_or_else(|| Error::corrupt("a header is damaged"));
            scan.out.problem(error)?;
        }
        let block = match block {
            Ok(block) if block.is_intact => block,
            // The damage does not seem to concern the sizes.
            Ok(block)
                if keys.is_none()
                    && matches!(block.kind, FILE | SERVICE)
                    && (block.next() == input.size() || is_block(&mut input, block.next())) =>
            {
                block
            }
            _ if keys.is_some() => break,
            _ => match find_block(scan, &mut input, at + 1)? {
                Some(found) => {
                    at = found;
                    continue;
                }
                None => break,
            },
        };
        at = block.next();
        if !has_main && !matches!(block.kind, MAIN | ENCRYPTION) {
            has_main = true;
            let error = Error::corrupt("the main header is missing");
            scan.out.problem(error)?;
        }
        let result = match block.kind {
            ENCRYPTION if keys.is_none() => {
                scan.out.names_encrypted = true;
                check_copy = false;
                keys = Some(unlock(scan, &block, &mut input, at)?);
                Ok(())
            }
            MAIN if !has_main => {
                has_main = true;
                main_header(scan, &block, volume).map(|volume| is_volume = volume)
            }
            FILE | SERVICE => file(scan, &block, source, volume, &mut check_copy),
            END => {
                let flags = block.fields().vint().unwrap_or(0);
                return Ok(match flags & END_MORE {
                    0 => End::Last,
                    _ => End::More,
                });
            }
            _ => Ok(()),
        };
        match result {
            Err(e) if e.code() == ErrorCode::Corrupt => scan.out.problem(e)?,
            // Limits and missing volumes are no damage.
            other => other?,
        }
    }
    let error = Error::truncated("the end of the archive is missing");
    scan.out.problem(error)?;
    Ok(match (scan.out.is_open(), is_volume) {
        (true, _) => End::More,
        (false, true) => End::Perhaps,
        (false, false) => End::Last,
    })
}

/// Returns whether the archive has several volumes.
fn main_header(scan: &mut Scan<'_>, block: &Block, volume: usize) -> Result<bool> {
    let mut fields = block.fields();
    let flags = fields.vint()?;
    scan.out.solid |= flags & MAIN_SOLID != 0;
    scan.out.recovery |= flags & MAIN_RECOVERY != 0;
    scan.out.locked |= flags & MAIN_LOCKED != 0;
    let number = match flags & MAIN_NUMBER {
        0 => 0,
        _ => fields.vint()?,
    };
    let is_volume = flags & MAIN_VOLUME != 0;
    if is_volume {
        scan.check_number(volume, number)?;
    }
    Ok(is_volume)
}

/// The length of the header that starts with `head`.
fn header_len(head: &[u8]) -> Result<usize> {
    let mut fields = Fields::new(head.get(CRC..).unwrap_or_default());
    let available = fields.len();
    let size = fields.vint()?;
    let size_len = available - fields.len();
    match usize::try_from(size) {
        Ok(size) if size > 0 && size <= MAX_HEADER && size_len <= MAX_SIZE_LEN => {
            Ok(CRC + size_len + size)
        }
        _ => Err(Error::corrupt("a header is damaged")),
    }
}

fn read_plain(input: &mut HeaderSource, at: u64) -> Result<Block> {
    let head = input.peek(at, CRC + MAX_SIZE_LEN)?;
    if head.len() < CRC + 1 {
        return Err(Error::truncated("the archive ends within a header"));
    }
    let len = header_len(head)?;
    let header = input.read(at, len)?.to_vec();
    Block::new(header.into(), at + len as u64)
}

fn read_encrypted(input: &mut HeaderSource, at: u64, keys: &Keys5) -> Result<Block> {
    let mut iv = [0; 16];
    iv.copy_from_slice(input.read(at, 16)?);
    let cbc = Cbc::aes256(&keys.cipher, iv);
    let (header, end) = input.decrypt(at + 16, cbc, |first| header_len(first))?;
    Block::new(header, end)
}

/// Read an encryption header and find the password.
fn unlock(
    scan: &Scan<'_>,
    block: &Block,
    input: &mut HeaderSource,
    next: u64,
) -> Result<Arc<Keys5>> {
    let mut fields = block.fields();
    let (crypt, _) = parse_encryption(&mut fields, false)?;
    scan.unlock(|password| {
        let keys = scan.keys.rar5(password, crypt.kdf, scan.ctx)?;
        if let Some(check) = crypt.check {
            return Ok((keys.check == check).then_some(keys));
        }
        match read_encrypted(input, next, &keys) {
            Ok(block) => Ok(block.is_intact.then_some(keys)),
            Err(e) if matches!(e.code(), ErrorCode::Corrupt | ErrorCode::Truncated) => Ok(None),
            Err(e) => Err(e),
        }
    })
}

/// The common part of the encryption header and the encryption record of a
/// file, which also has an initialisation vector. The second value tells
/// whether the checksums of the file are keyed.
fn parse_encryption(fields: &mut Fields<'_>, has_iv: bool) -> Result<(Crypt5, bool)> {
    const HAS_CHECK: u64 = 1;
    const KEYED: u64 = 2;
    let version = fields.vint()?;
    if version != 0 {
        return Err(Error::unsupported_method(format!(
            "encryption version {version} is not supported"
        )));
    }
    let flags = fields.vint()?;
    let kdf = Kdf5 {
        rounds: fields.u8()?,
        salt: fields.array()?,
    };
    let iv = if has_iv { fields.array()? } else { [0; 16] };
    let check = match flags & HAS_CHECK {
        0 => None,
        _ => password_check(fields.array()?),
    };
    Ok((Crypt5 { kdf, iv, check }, flags & KEYED != 0))
}

/// Whether there is a sound header of a file or of the end of the archive.
fn is_block(input: &mut HeaderSource, at: u64) -> bool {
    /// Headers are much smaller, and random data would be hashed for nothing.
    const LONGEST: usize = 1 << 16;
    let Ok(head) = input.peek(at, CRC + MAX_SIZE_LEN) else {
        return false;
    };
    if !header_len(head).is_ok_and(|len| len <= LONGEST) {
        return false;
    }
    read_plain(input, at).is_ok_and(|block| {
        block.is_intact
            && match block.kind {
                FILE | SERVICE => parse_file(&block).is_ok(),
                END => true,
                _ => false,
            }
    })
}

/// The place of the next sound header at or after `at`.
fn find_block(scan: &Scan<'_>, input: &mut HeaderSource, mut at: u64) -> Result<Option<u64>> {
    const STEP: usize = 1 << 16;
    const HEAD: usize = CRC + MAX_SIZE_LEN + 2;
    loop {
        scan.ctx.check_cancelled()?;
        let data = input.search(at, STEP);
        for offset in 0..data.len() {
            let mut fields = Fields::new(data.get(offset + CRC..).unwrap_or_default());
            // Type and flags are small numbers. This rules out nearly all of the
            // places in random data before anything has to be hashed.
            let likely = fields.vint().is_ok()
                && matches!(fields.u8(), Ok(2 | 3 | 5))
                && matches!(fields.u8(), Ok(0..=0x7f));
            let place = at + offset as u64;
            if likely && is_block(input, place) {
                return Ok(Some(place));
            }
        }
        if data.len() < STEP {
            return Ok(None);
        }
        at += (STEP - HEAD) as u64;
    }
}

/// Take over a file or service header.
fn file(
    scan: &mut Scan<'_>,
    block: &Block,
    source: &SharedSource,
    volume: usize,
    check_copy: &mut bool,
) -> Result<()> {
    let volume_size = source.size();
    let mut header = parse_file(block)?;
    let mut part = Part {
        volume,
        range: block.end..block.next(),
        check: Check::default(),
    };
    if part.range.end > volume_size {
        let error = Error::truncated("the archive ends within the data of a file");
        scan.out.problem(error.clone())?;
        part.range.end = volume_size.max(part.range.start);
        header.member.cut = Some(error);
    }
    if block.kind == FILE {
        return scan.out.file(header, part, scan.ctx);
    }
    let Text::Unicode(name) = &header.name else {
        return Ok(());
    };
    match name.as_str() {
        "CMT" if scan.out.comment.is_none() => {
            let mut comment = header.member;
            comment.parts.push(part);
            scan.out.comment = Some((comment, CommentEncoding::Utf8));
        }
        "RR" => {
            scan.out.recovery = true;
            if *check_copy
                && block.is_intact
                && header.member.codec.is_none()
                && matches!(header.member.encryption, Encryption::None)
                && !header.split_before
                && !header.split_after
                && header.member.cut.is_none()
            {
                *check_copy = false;
                let start = block.end.saturating_sub(block.header.len() as u64);
                let copy = crate::recovery::single_sector(scan, source, volume, start, part.range);
                if let Err(error) = copy
                    && error.is_fatal()
                {
                    return Err(error);
                }
            }
        }
        "STM" => scan.out.streams += 1,
        _ => {}
    }
    Ok(())
}

fn parse_file(block: &Block) -> Result<FileHeader> {
    let mut fields = block.fields();
    let flags = fields.vint()?;
    let size = fields.vint()?;
    let attributes = fields.vint()?;
    let mut meta = Metadata::default();
    if flags & FILE_TIME != 0 {
        meta.modified = time::from_unix(fields.u32()?.into());
    }
    let mut check = Check::default();
    if flags & FILE_CRC != 0 {
        check.crc32 = Some(fields.u32()?);
    }
    let compression = fields.vint()?;
    let system = fields.vint()?;
    let mut name = parse_name(fields.counted()?);

    match system {
        SYSTEM_WINDOWS => meta.dos_attributes = Some(attributes as u32),
        SYSTEM_UNIX => {
            meta.unix_mode = Some(attributes as u32 & 0o7777);
            if !matches!(attributes & 0xf000, 0 | 0x4000 | 0x8000 | 0xa000) {
                meta.kind = EntryKind::Special;
            }
        }
        _ => {}
    }
    if flags & FILE_DIRECTORY != 0 {
        meta.kind = EntryKind::Directory;
    }

    let mut link = None;
    let mut encryption = Encryption::None;
    for record in block.records() {
        // Most service data is skipped, whatever its header says.
        let (kind, mut fields) = match record {
            Ok(record) => record,
            Err(_) if block.kind == SERVICE => break,
            Err(e) => return Err(e),
        };
        match kind {
            RECORD_ENCRYPTION => {
                encryption = match parse_encryption(&mut fields, true) {
                    Ok((crypt, keyed)) => {
                        check.keyed = keyed;
                        Encryption::Aes256(Box::new(crypt))
                    }
                    Err(e) if e.code() == ErrorCode::UnsupportedMethod => {
                        Encryption::Unsupported("a future version of RAR")
                    }
                    Err(e) => return Err(e),
                };
            }
            RECORD_HASH => {
                const BLAKE2SP: u64 = 0;
                if fields.vint()? == BLAKE2SP {
                    check.blake2sp = Some(Box::new(fields.array()?));
                }
            }
            RECORD_TIMES => read_times(&mut fields, &mut meta)?,
            RECORD_VERSION => {
                fields.vint()?;
                let number = fields.vint()?;
                match &mut name {
                    Text::Unicode(name) => name.push_str(&format!(";{number}")),
                    Text::Legacy(name) => name.extend(format!(";{number}").bytes()),
                }
            }
            RECORD_LINK => {
                let number = fields.vint()?;
                let kind = match number {
                    1..=3 => LinkKind::Symbolic,
                    4 => LinkKind::Hard,
                    5 => LinkKind::Copy,
                    _ => continue,
                };
                fields.vint()?;
                let mut target = parse_name(fields.counted()?);
                // Absolute targets are of no use on other systems anyway.
                if let (2 | 3, Text::Unicode(path)) = (number, &mut target)
                    && !path.starts_with('\\')
                {
                    *path = path.replace('\\', "/");
                }
                let target = Some(target);
                link = Some(Link { kind, target });
            }
            RECORD_OWNER => read_owner(&mut fields, &mut meta)?,
            _ => {}
        }
    }

    let level = (compression >> 7 & 7) as u8;
    let version = (compression & 0x3f) as u8;
    let is_v7_header = version == 1;
    let exponent = compression >> 10 & if is_v7_header { 0x1f } else { 0x0f };
    let mut dictionary = (128u64 << 10) << exponent;
    if is_v7_header {
        dictionary += dictionary / 32 * (compression >> 15 & 0x1f);
    }
    let codec = match (level, version) {
        (0, _) => None,
        (1..=5, 0) => Some(Codec::Rar50),
        (1..=5, 1) if compression >> 20 & 1 != 0 => Some(Codec::Rar50),
        (1..=5, 1) => Some(Codec::Rar70),
        _ => Some(Codec::Unknown(version)),
    };
    Ok(FileHeader {
        name,
        link,
        meta,
        level,
        member: Member {
            size: (flags & FILE_UNKNOWN_SIZE == 0).then_some(size),
            codec,
            dictionary: codec.map_or(0, |_| dictionary),
            solid: compression & 0x40 != 0,
            encryption,
            check,
            ..Member::default()
        },
        comment: None,
        split_before: block.flags & SPLIT_BEFORE != 0,
        split_after: block.flags & SPLIT_AFTER != 0,
    })
}

fn read_times(fields: &mut Fields<'_>, meta: &mut Metadata) -> Result<()> {
    const UNIX: u64 = 1;
    const NANOSECONDS: u64 = 0x10;
    let flags = fields.vint()?;
    let mut times: [Option<Timestamp>; 3] = [None; 3];
    let present = |i: usize| flags >> (i + 1) & 1 != 0;
    for (i, time) in times.iter_mut().enumerate() {
        if !present(i) {
            continue;
        }
        *time = if flags & UNIX != 0 {
            time::from_unix(fields.u32()?.into())
        } else {
            time::from_filetime(fields.u64()?)
        };
    }
    if flags & UNIX != 0 && flags & NANOSECONDS != 0 {
        for (i, time) in times.iter_mut().enumerate() {
            if !present(i) {
                continue;
            }
            let nanos = fields.u32()?;
            let precise = time.and_then(|t| {
                let (seconds, _) = time::to_unix_nanos(t);
                time::from_unix_nanos(seconds, nanos)
            });
            *time = precise.or(*time);
        }
    }
    let [modified, created, accessed] = times;
    meta.modified = modified.or(meta.modified);
    meta.created = created;
    meta.accessed = accessed;
    Ok(())
}

fn read_owner(fields: &mut Fields<'_>, meta: &mut Metadata) -> Result<()> {
    let flags = fields.vint()?;
    let mut text = |flag: u64| -> Result<Option<String>> {
        if flags & flag == 0 {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(fields.counted()?).into_owned(),
        ))
    };
    meta.user = text(1)?;
    meta.group = text(2)?;
    let mut number = |flag: u64| -> Result<Option<u32>> {
        if flags & flag == 0 {
            return Ok(None);
        }
        Ok(u32::try_from(fields.vint()?).ok())
    };
    meta.uid = number(4)?;
    meta.gid = number(8)?;
    Ok(())
}

/// Names with bytes that could not be converted get them back.
fn parse_name(raw: &[u8]) -> Text {
    const MARK: char = '\u{fffe}';
    let Ok(name) = std::str::from_utf8(raw) else {
        return Text::Legacy(raw.to_vec());
    };
    if !name.contains(MARK) {
        return Text::Unicode(name.to_owned());
    }
    let mut bytes = Vec::with_capacity(raw.len());
    for c in name.chars() {
        match u32::from(c) {
            _ if c == MARK => {}
            code @ 0xe080..=0xe0ff => bytes.push(code as u8),
            _ => bytes.extend(c.encode_utf8(&mut [0; 4]).bytes()),
        }
    }
    Text::Legacy(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file header with these fields after the CRC-32 and these records.
    fn file(compression: u64, name: &[u8], records: &[&[u8]]) -> FileHeader {
        let number = |mut value: u64| {
            let mut bytes = Vec::new();
            while value > 0x7f {
                bytes.push(value as u8 | 0x80);
                value >>= 7;
            }
            bytes.push(value as u8);
            bytes
        };
        let counted = |data: &[u8]| [number(data.len() as u64), data.to_vec()].concat();
        let extra: Vec<u8> = records.iter().flat_map(|record| counted(record)).collect();
        let body = [
            // Type and flags of the block, then size, attributes and flags of
            // the file.
            vec![2, 1],
            number(extra.len() as u64),
            vec![0, 0, 0],
            number(compression),
            vec![1],
            counted(name),
            extra,
        ];
        let body = counted(&body.concat());
        let header = [&crc32fast::hash(&body).to_le_bytes()[..], &body].concat();
        let block = Block::new(header.into(), 0).unwrap();
        assert!(block.is_intact);
        parse_file(&block).unwrap()
    }

    /// The sizes are those that the official program shows for such files.
    #[test]
    fn dictionaries_of_rar_5_and_7() {
        const MIB: u64 = 1 << 20;
        for (version, exponent, fraction, size) in [
            (0, 0, 0, MIB / 8),
            (0, 15, 0, 4096 * MIB),
            (1, 3, 0, MIB),
            (1, 15, 1, 4224 * MIB),
            (1, 16, 31, 16128 * MIB),
            (1, 17, 5, 18944 * MIB),
        ] {
            let compression = version | 3 << 7 | exponent << 10 | fraction << 15;
            let member = file(compression, b"x", &[]).member;
            assert_eq!(member.dictionary, size);
            let codec = [Codec::Rar50, Codec::Rar70][version as usize];
            assert_eq!(member.codec, Some(codec));
        }
        // Compatible data in an archive with other files that need RAR 7.
        let member = file(1 | 3 << 7 | 1 << 20, b"x", &[]).member;
        assert_eq!(member.codec, Some(Codec::Rar50));
        assert_eq!(file(0, b"x", &[]).member.codec, None);
    }

    #[test]
    fn names_that_are_not_unicode() {
        let mapped = "\u{fffe}caf\u{e0e9}.txt";
        let name = file(0, mapped.as_bytes(), &[]).name;
        assert_eq!(name, Text::Legacy(b"caf\xe9.txt".to_vec()));
        let name = file(0, b"caf\xe9.txt", &[]).name;
        assert_eq!(name, Text::Legacy(b"caf\xe9.txt".to_vec()));
    }

    #[test]
    fn times_of_windows_and_unix() {
        // 2009-02-13 23:31:30 UTC, the second one a quarter of a second later.
        let filetime = |ticks: u64| (128_790_414_900_000_000 + ticks).to_le_bytes();
        let windows = [&[3, 6][..], &filetime(0), &filetime(2_500_000)].concat();
        let nanos = 250_000_000u32.to_le_bytes();
        let seconds = 1_234_567_890u32.to_le_bytes();
        let unix = [&[3, 0x17][..], &seconds, &seconds, &[0; 4], &nanos].concat();
        for record in [windows, unix] {
            let meta = file(0, b"x", &[&record]).meta;
            assert_eq!(meta.modified, time::from_unix(1_234_567_890));
            let later = time::from_unix_nanos(1_234_567_890, 250_000_000);
            assert_eq!((meta.created, meta.accessed), (later, None));
        }
    }

    #[test]
    fn links_of_windows() {
        let link = |kind: u8, target: &[u8]| {
            let record = [&[5, kind, 0, target.len() as u8], target].concat();
            match file(0, b"x", &[&record]).link.unwrap().target.unwrap() {
                Text::Unicode(target) => target,
                Text::Legacy(_) => panic!("the target is Unicode"),
            }
        };
        assert_eq!(link(1, br"a\b"), r"a\b");
        assert_eq!(link(2, br"..\a\b"), "../a/b");
        assert_eq!(link(3, br"\??\C:\a"), r"\??\C:\a");
    }

    #[test]
    fn numeric_owners() {
        let meta = file(0, b"x", &[&[6, 0x0f, 2, b'm', b'e', 1, b'g', 0xe8, 7, 0]]).meta;
        assert_eq!(meta.user.as_deref(), Some("me"));
        assert_eq!(meta.group.as_deref(), Some("g"));
        assert_eq!((meta.uid, meta.gid), (Some(1000), Some(0)));
    }
}
