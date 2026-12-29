//! The container format of RAR 1.5 to 4.x.
//!
//! An archive is a sequence of blocks. All numbers are little-endian:
//!
//! ```text
//! crc      u16  lower half of the CRC-32 of the header from `type` on
//! type     u8
//! flags    u16  0x8000: data follows the header, 0x4000: may be ignored
//! size     u16  of the header, including these fields
//! add_size u32  size of the data, only with flag 0x8000
//! ...           fields depending on the type
//! ```
//!
//! | Type | Block                                                            |
//! |------|------------------------------------------------------------------|
//! | 0x72 | marker, always `52 61 72 21 1a 07 00`                            |
//! | 0x73 | main header                                                      |
//! | 0x74 | file                                                             |
//! | 0x75 | comment, only inside of main and file headers, up to RAR 2.9     |
//! | 0x76, 0x79 | authenticity information                                   |
//! | 0x77 | extended attributes or Unix owner, up to RAR 2.9                 |
//! | 0x78 | recovery record, up to RAR 2.9                                   |
//! | 0x7a | service data, built like a file                                  |
//! | 0x7b | end of the archive or volume                                     |
//!
//! **Main header.** After the common fields come 6 reserved bytes and, with flag
//! 2, a comment block. Its flags: 1 volume, 2 comment, 4 locked, 8 solid, 0x10
//! volumes are named `.partN.rar`, 0x40 recovery record, 0x80 all further headers
//! are encrypted, 0x100 first volume (since RAR 3.0).
//!
//! **Files and service data:**
//!
//! ```text
//! packed size u32 (= add_size) | unpacked size u32 | system u8 | crc32 u32 |
//! DOS time u32 | version needed u8 | method u8 (0x30 store .. 0x35 best) |
//! name length u16 | attributes u32 |
//! [upper halves of both sizes, u32 each: flag 0x100] | name |
//! [salt, 8 bytes: flag 0x400] | [times: flag 0x1000] | [comment block: flag 8]
//! ```
//!
//! Flags: 1 continued from the previous volume, 2 continues in the next one, 4
//! encrypted, 0x10 solid. Bits 5 to 7 give the dictionary (64 KiB << n), or
//! mark a directory if all are set. An unpacked size with all bits set is unknown.
//! The system is 0 DOS, 1 OS/2, 2 Windows, 3 Unix, 4 Mac OS, 5 BeOS.
//!
//! If the file goes on in another volume, the checksum is that of the packed
//! data in this volume; only the last part has the checksum of the file.
//!
//! *Names* use a backslash as separator and are in the code page of the author.
//! With flag 0x200 they are either UTF-8 or, if they contain a zero byte, followed
//! by the UTF-16 form in a [compressed notation](unicode_name). With flag 0x800
//! they end in `;n`, which numbers old versions of a file.
//!
//! *Times* start with 16 bits, 4 for each of modification, creation, access and
//! archiving time from the top: 8 present, 4 one second more than the DOS time, 0
//! to 3 bytes of a fraction. Every time but the first is preceded by its own DOS
//! time. The fraction counts 100 ns; missing low bytes are zero.
//!
//! **Service data** is named `CMT` (archive comment, UTF-16 if attribute 1 is
//! set), `RR` (recovery record), `STM` (NTFS stream), `ACL`, `UOW` (Unix owner:
//! user and group separated by a zero byte, in the header after the name) and so
//! on. It belongs to the file before it.
//!
//! **End of archive.** Flags: 1 there is another volume, 2 a CRC-32 of the volume
//! follows (not compared here, as everything in it has a checksum of its own), 8
//! the number of the volume follows. Before RAR 3.0 there was no such block, and
//! since then the switch `-en` leaves it out. An archive without it that was cut
//! off exactly between two blocks looks complete.
//!
//! **Encrypted headers** each start with a salt of 8 bytes and are padded with
//! zeros to a multiple of 16 bytes.
//!
//! The facts come from the `technote.txt` files of RAR 3.0 and 4.2 for Linux,
//! from rardecode and libarchive (see the crate documentation) and from looking
//! at archives made by RAR 2.5 to 5.0.

use babydeer_core::{
    EntryKind, Error, ErrorCode, Metadata, Password, Result,
    source::SharedSource,
    time::{self, Timestamp},
};
use zeroize::Zeroizing;

use crate::{
    archive::{
        Check, Codec, CommentEncoding, Encryption, FileHeader, Link, LinkKind, Member, Part,
        ShortCheck, Text,
    },
    crypto::{Cbc, Legacy},
    fields::Fields,
    headers::{End, HeaderSource, Scan},
    volume::Naming,
};

const MAIN: u8 = 0x73;
const FILE: u8 = 0x74;
const COMMENT: u8 = 0x75;
const AUTHENTICITY: u8 = 0x76;
const OLD_SERVICE: u8 = 0x77;
const OLD_RECOVERY: u8 = 0x78;
const SIGNATURE: u8 = 0x79;
const SERVICE: u8 = 0x7a;
const END: u8 = 0x7b;

const HAS_DATA: u16 = 0x8000;

const MAIN_VOLUME: u16 = 0x0001;
const MAIN_COMMENT: u16 = 0x0002;
const MAIN_LOCKED: u16 = 0x0004;
const MAIN_SOLID: u16 = 0x0008;
const MAIN_NEW_NAMING: u16 = 0x0010;
const MAIN_RECOVERY: u16 = 0x0040;
const MAIN_ENCRYPTED: u16 = 0x0080;

const FILE_SPLIT_BEFORE: u16 = 0x0001;
const FILE_SPLIT_AFTER: u16 = 0x0002;
const FILE_ENCRYPTED: u16 = 0x0004;
const FILE_COMMENT: u16 = 0x0008;
const FILE_SOLID: u16 = 0x0010;
const FILE_DICTIONARY: u16 = 0x00e0;
const FILE_LARGE: u16 = 0x0100;
const FILE_UNICODE: u16 = 0x0200;
const FILE_SALT: u16 = 0x0400;
const FILE_TIMES: u16 = 0x1000;

const END_MORE: u16 = 0x0001;
const END_CRC: u16 = 0x0002;
const END_NUMBER: u16 = 0x0008;

const STORE: u8 = 0x30;
const BEST: u8 = 0x35;

/// Size of the marker block at the start of the archive.
const MARKER: u64 = 7;
/// Size of the fields every block has.
const COMMON: usize = 7;
/// Size of the main header without the comment in it.
const MAIN_FIXED: usize = 13;
/// Size of a comment block without the text.
const COMMENT_FIXED: u64 = 13;
const SALT: usize = 8;

/// A header and the place of its data.
struct Block {
    header: Zeroizing<Vec<u8>>,
    kind: u8,
    flags: u16,
    /// Where the header ends and the data begins.
    end: u64,
    data_size: u64,
}

impl Block {
    fn new(header: Zeroizing<Vec<u8>>, end: u64) -> Result<Self> {
        let mut fields = Fields::new(&header);
        fields.u16()?;
        let kind = fields.u8()?;
        let flags = fields.u16()?;
        fields.u16()?;
        let mut data_size = 0;
        if flags & HAS_DATA != 0 || matches!(kind, FILE | SERVICE) {
            data_size = u64::from(fields.u32()?);
            if matches!(kind, FILE | SERVICE) && flags & FILE_LARGE != 0 {
                fields.take(21)?;
                data_size |= u64::from(fields.u32()?) << 32;
            }
        }
        Ok(Block {
            header,
            kind,
            flags,
            end,
            data_size,
        })
    }

    /// The fields after the common ones.
    fn fields(&self) -> Fields<'_> {
        Fields::new(self.header.get(COMMON..).unwrap_or_default())
    }

    /// Where the next block should be.
    fn next(&self) -> u64 {
        self.end.saturating_add(self.data_size)
    }

    /// Whether the checksum is right.
    fn is_intact(&self) -> bool {
        let checked = match self.kind {
            // Comments inside of headers came later than the checksum.
            MAIN if self.flags & MAIN_COMMENT != 0 => MAIN_FIXED,
            FILE | SERVICE if self.flags & FILE_COMMENT != 0 => match parse_file(self) {
                Ok((_, rest)) => self.header.len() - rest.len(),
                Err(_) => return false,
            },
            // The checksum of the Unix owner (0x101) is always wrong.
            OLD_SERVICE if self.header.get(11..13) == Some(&[0x01, 0x01]) => return true,
            AUTHENTICITY | SIGNATURE => return true,
            _ => self.header.len(),
        };
        let header = self
            .header
            .get(..checked)
            .and_then(<[u8]>::split_first_chunk);
        header.is_some_and(|(crc, data)| crc32fast::hash(data) as u16 == u16::from_le_bytes(*crc))
    }
}

/// Whether the main header, with which `archive` begins, is that of a volume.
/// `None` if there is another header.
pub(crate) fn is_volume(archive: &[u8]) -> Option<bool> {
    let mut fields = Fields::new(archive);
    fields.u16().ok()?;
    let kind = fields.u8().ok()?;
    let flags = fields.u16().ok()?;
    (kind == MAIN).then_some(flags & MAIN_VOLUME != 0)
}

/// Avoid searching ordinary volumes for recovery signatures inside files.
/// A damaged main header might itself be repairable.
pub(crate) fn may_recover(source: &SharedSource) -> bool {
    let mut input = HeaderSource::new(source);
    match read_plain(&mut input, MARKER) {
        Ok(main) if main.kind == MAIN && main.is_intact() => {
            main.flags & (MAIN_ENCRYPTED | MAIN_RECOVERY) == MAIN_RECOVERY
        }
        _ => true,
    }
}

/// Read the headers of one volume.
pub(crate) fn scan(scan: &mut Scan<'_>, source: &SharedSource, volume: usize) -> Result<End> {
    let mut input = HeaderSource::new(source);
    let mut at = MARKER;
    scan.out.backslashes = true;

    let main = read_plain(&mut input, at);
    let mut is_volume = false;
    let mut password = None;
    if let Ok(main) = &main
        && main.kind == MAIN
        && main.is_intact()
    {
        let flags = main.flags;
        at = main.next();
        is_volume = flags & MAIN_VOLUME != 0;
        if is_volume && volume == 0 {
            scan.check_name()?;
        }
        scan.out.solid |= flags & MAIN_SOLID != 0;
        scan.out.locked |= flags & MAIN_LOCKED != 0;
        scan.out.recovery |= flags & MAIN_RECOVERY != 0;
        scan.naming = match flags & MAIN_NEW_NAMING {
            0 => Naming::Extension,
            _ => Naming::Numbered,
        };
        if volume == 0 && flags & MAIN_COMMENT != 0 {
            let block = main.header.get(MAIN_FIXED..).unwrap_or_default();
            let place = main.end - block.len() as u64;
            let comment = old_comment(block, place, volume);
            scan.out.comment = comment.map(|c| (c, CommentEncoding::Legacy));
        }
        if flags & MAIN_ENCRYPTED != 0 {
            scan.out.names_encrypted = true;
            let found = unlock(scan, &mut input, at)?;
            scan.keys.trust(&found);
            password = Some(found);
        }
    } else {
        let error = main.err();
        let error = error.unwrap_or_else(|| Error::corrupt("the main header is damaged"));
        scan.out.problem(error)?;
        match find_block(scan, &mut input, at)? {
            Some(found) => at = found,
            None => return Ok(End::Last),
        }
    }

    while at < input.size() {
        scan.ctx.check_cancelled()?;
        let block = match &password {
            None => read_plain(&mut input, at),
            Some(password) => read_encrypted(scan, &mut input, at, password),
        };
        let trusted = block.as_ref().is_ok_and(Block::is_intact);
        if !trusted {
            // Old archives have no mark at the end, and transfers by modem used
            // to fill up the last block.
            if password.is_none() && is_padding(&mut input, at) {
                break;
            }
            let error = block.as_ref().err().cloned();
            let error = error.unwrap_or_else(|| Error::corrupt("a header is damaged"));
            scan.out.problem(error)?;
        }
        let block = match block {
            Ok(block) if trusted => block,
            // The damage does not seem to concern the sizes.
            Ok(block)
                if password.is_none()
                    && matches!(block.kind, FILE | SERVICE)
                    && (block.next() == input.size() || is_block(&mut input, block.next())) =>
            {
                block
            }
            _ if password.is_some() => break,
            _ => match find_block(scan, &mut input, at + 1)? {
                Some(found) => {
                    at = found;
                    continue;
                }
                None => break,
            },
        };
        match block.kind {
            FILE | SERVICE => {
                if let Err(error) = file(scan, &block, input.size(), volume) {
                    // Limits and missing volumes are no damage.
                    if !matches!(error.code(), ErrorCode::Corrupt) {
                        return Err(error);
                    }
                    scan.out.problem(error)?;
                }
            }
            OLD_RECOVERY => scan.out.recovery = true,
            END => {
                if block.flags & END_NUMBER != 0 {
                    let mut fields = block.fields();
                    let crc_len = if block.flags & END_CRC != 0 { 4 } else { 0 };
                    match fields.take(crc_len).and_then(|_| fields.u16()) {
                        Ok(number) => scan.check_number(volume, number.into())?,
                        Err(error) => scan.out.problem(error)?,
                    }
                }
                return Ok(match block.flags & END_MORE {
                    0 => End::Last,
                    _ => End::More,
                });
            }
            _ => {}
        }
        at = block.next();
    }
    Ok(if scan.out.is_open() {
        End::More
    } else if is_volume {
        End::Perhaps
    } else {
        End::Last
    })
}

fn read_plain(input: &mut HeaderSource, at: u64) -> Result<Block> {
    let mut common = Fields::new(input.read(at, COMMON)?);
    common.take(COMMON - 2)?;
    let size = usize::from(common.u16()?);
    if size < COMMON {
        return Err(Error::corrupt("a header is damaged"));
    }
    let header = input.read(at, size)?.to_vec();
    Block::new(header.into(), at + size as u64)
}

fn read_encrypted(
    scan: &Scan<'_>,
    input: &mut HeaderSource,
    at: u64,
    password: &Password,
) -> Result<Block> {
    let mut salt = [0; SALT];
    salt.copy_from_slice(input.read(at, SALT)?);
    let keys = scan.keys.rar3(password, Some(salt));
    let cbc = Cbc::aes128(&keys.key, keys.iv);
    let (header, end) = input.decrypt(at + SALT as u64, cbc, |first| {
        match u16::from_le_bytes([first[5], first[6]]) {
            size if usize::from(size) < COMMON => Err(Error::corrupt("a header is damaged")),
            size => Ok(size.into()),
        }
    })?;
    Block::new(header, end)
}

/// Find the password that makes sense of the header at `at`.
fn unlock(scan: &Scan<'_>, input: &mut HeaderSource, at: u64) -> Result<Password> {
    if input.size().saturating_sub(at) < (SALT + crate::crypto::BLOCK) as u64 {
        return Err(Error::truncated("the archive ends after the main header"));
    }
    scan.unlock(|password| {
        scan.ctx.check_cancelled()?;
        match read_encrypted(scan, input, at, password) {
            Ok(block) => {
                let sensible = (MAIN..=END).contains(&block.kind) && block.is_intact();
                Ok(sensible.then(|| password.clone()))
            }
            // Random bytes in place of a size.
            Err(e) if matches!(e.code(), ErrorCode::Corrupt | ErrorCode::Truncated) => Ok(None),
            Err(e) => Err(e),
        }
    })
}

/// Whether only filler follows.
fn is_padding(input: &mut HeaderSource, at: u64) -> bool {
    const LONGEST: usize = 1024;
    input
        .peek(at, LONGEST + 1)
        .is_ok_and(|rest| rest.len() <= LONGEST && rest.iter().all(|b| matches!(b, 0 | 0x1a)))
}

/// Whether `data` could begin with the header of a file or of the end of the
/// archive. This rules out nearly all places in ordinary data before a header is
/// copied and hashed there.
fn is_likely(data: &[u8]) -> bool {
    match data.get(2) {
        Some(&(FILE | SERVICE)) => data
            .get(25)
            .is_none_or(|method| (STORE..=BEST).contains(method)),
        Some(&END) => matches!(data.get(5..7), Some([..=64, 0])),
        _ => false,
    }
}

/// Whether there is a sound header of a file or of the end of the archive.
fn is_block(input: &mut HeaderSource, at: u64) -> bool {
    read_plain(input, at).is_ok_and(|block| {
        let is_sensible =
            is_likely(&block.header) && (block.kind == END || parse_file(&block).is_ok());
        is_sensible && block.is_intact()
    })
}

/// The place of the next sound header at or after `at`.
fn find_block(scan: &Scan<'_>, input: &mut HeaderSource, mut at: u64) -> Result<Option<u64>> {
    const STEP: usize = 1 << 16;
    loop {
        scan.ctx.check_cancelled()?;
        let data = input.search(at, STEP);
        for offset in 0..data.len() {
            let place = at + offset as u64;
            if is_likely(&data[offset..]) && is_block(input, place) {
                return Ok(Some(place));
            }
        }
        if data.len() < STEP {
            return Ok(None);
        }
        at += (STEP - COMMON + 1) as u64;
    }
}

/// Take over a file or service header.
fn file(scan: &mut Scan<'_>, block: &Block, volume_size: u64, volume: usize) -> Result<()> {
    let (mut header, rest) = parse_file(block)?;
    // RAR 1.5 has only the archive-wide solid flag.
    if header.member.codec == Some(Codec::Rar15) {
        header.member.solid |= scan.out.solid;
    }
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
        if block.flags & FILE_COMMENT != 0 {
            let place = block.end - rest.len() as u64;
            header.comment = old_comment(rest.rest(), place, volume);
        }
        return scan.out.file(header, part, scan.ctx);
    }
    let Text::Legacy(name) = &header.name else {
        return Ok(());
    };
    match name.as_slice() {
        b"CMT" if scan.out.comment.is_none() => {
            // Not a file, so there are no attributes in this place.
            let encoding = match block.header.get(28) {
                Some(attributes) if attributes & 1 != 0 => CommentEncoding::Utf16,
                _ => CommentEncoding::Legacy,
            };
            let mut comment = header.member;
            comment.parts.push(part);
            scan.out.comment = Some((comment, encoding));
        }
        b"RR" => scan.out.recovery = true,
        b"STM" => scan.out.streams += 1,
        b"UOW" => {
            let mut names = rest.rest().split(|&b| b == 0);
            let mut name = || {
                let name = names.next().filter(|n| !n.is_empty())?;
                Some(String::from_utf8_lossy(name).into_owned())
            };
            if let Some(file) = scan.out.last_file() {
                file.meta.user = name();
                file.meta.group = name();
            }
        }
        _ => {}
    }
    Ok(())
}

/// The fields of a file or service header and what follows them.
fn parse_file(block: &Block) -> Result<(FileHeader, Fields<'_>)> {
    let flags = block.flags;
    let mut fields = block.fields();
    fields.u32()?;
    let low_size = fields.u32()?;
    let system = fields.u8()?;
    let crc32 = fields.u32()?;
    let dos_time = fields.u32()?;
    let version = fields.u8()?;
    let method = fields.u8()?;
    let name_len = usize::from(fields.u16()?);
    let attributes = fields.u32()?;
    let size = if flags & FILE_LARGE != 0 {
        fields.u32()?;
        let size = u64::from(fields.u32()?) << 32 | u64::from(low_size);
        Some(size).filter(|&size| size != u64::MAX)
    } else {
        Some(low_size)
            .filter(|&size| size != u32::MAX)
            .map(u64::from)
    };
    let raw_name = fields.take(name_len)?;
    let salt = match flags & FILE_SALT {
        0 => None,
        _ => Some(fields.array()?),
    };
    let mut meta = Metadata {
        modified: time::from_dos_u32(dos_time),
        ..Metadata::default()
    };
    if flags & FILE_TIMES != 0 {
        // RAR 3 and 4 leave them out but not the flag when they copy the headers of
        // other files to a changed archive.
        read_times(&mut fields, &mut meta).ok();
    }

    let mut link = None;
    if system_is_unix(system) {
        let mode = attributes & 0xffff;
        meta.unix_mode = Some(mode & 0o7777);
        match mode & 0xf000 {
            0x4000 => meta.kind = EntryKind::Directory,
            0xa000 => {
                link = Some(Link {
                    kind: LinkKind::Symbolic,
                    target: None,
                });
            }
            0 | 0x8000 => {}
            _ => meta.kind = EntryKind::Special,
        }
    } else if system <= WINDOWS {
        meta.dos_attributes = Some(attributes);
        if attributes & 0x10 != 0 {
            meta.kind = EntryKind::Directory;
        }
    }
    let mut dictionary = 0;
    if flags & FILE_DICTIONARY == FILE_DICTIONARY {
        meta.kind = EntryKind::Directory;
    } else {
        dictionary = 0x10000 << ((flags & FILE_DICTIONARY) >> 5);
    }

    let encryption = match version {
        _ if flags & FILE_ENCRYPTED == 0 => Encryption::None,
        29.. => Encryption::Aes128 { salt },
        20.. => Encryption::Legacy(Legacy::Rar20),
        15.. => Encryption::Legacy(Legacy::Rar15),
        _ => Encryption::Legacy(Legacy::Rar13),
    };
    let header = FileHeader {
        name: parse_name(raw_name, flags & FILE_UNICODE != 0),
        link,
        level: method.wrapping_sub(STORE),
        member: Member {
            size,
            codec: codec(method, version),
            dictionary,
            solid: flags & FILE_SOLID != 0,
            encryption,
            check: Check {
                crc32: Some(crc32),
                ..Check::default()
            },
            ..Member::default()
        },
        meta,
        comment: None,
        split_before: flags & FILE_SPLIT_BEFORE != 0,
        split_after: flags & FILE_SPLIT_AFTER != 0,
    };
    Ok((header, fields))
}

const WINDOWS: u8 = 2;

fn system_is_unix(system: u8) -> bool {
    const UNIX: u8 = 3;
    const BEOS: u8 = 5;
    matches!(system, UNIX | BEOS)
}

fn codec(method: u8, version: u8) -> Option<Codec> {
    match (method, version) {
        (STORE, _) => None,
        (0x31..=0x35, 15) => Some(Codec::Rar15),
        (0x31..=0x35, 20 | 26) => Some(Codec::Rar20),
        (0x31..=0x35, 29 | 36) => Some(Codec::Rar29),
        (0x31..=0x35, _) => Some(Codec::Unknown(version)),
        _ => Some(Codec::Unknown(method)),
    }
}

/// A comment block inside of a header. `place` is its offset in the volume.
fn old_comment(block: &[u8], place: u64, volume: usize) -> Option<Member> {
    let mut fields = Fields::new(block);
    fields.u16().ok()?;
    if fields.u8().ok()? != COMMENT {
        return None;
    }
    fields.u16().ok()?;
    let len = u64::from(fields.u16().ok()?);
    let size = fields.u16().ok()?;
    let version = fields.u8().ok()?;
    let method = fields.u8().ok()?;
    let crc16 = fields.u16().ok()?;
    if len < COMMENT_FIXED || len > block.len() as u64 {
        return None;
    }
    Some(Member {
        parts: vec![Part {
            volume,
            range: place + COMMENT_FIXED..place + len,
            check: Check::default(),
        }],
        size: Some(size.into()),
        codec: codec(method, version),
        dictionary: 0x10000,
        check: Check {
            short: Some(ShortCheck::Crc(crc16)),
            ..Check::default()
        },
        ..Member::default()
    })
}

/// Refine the modification time and read the others.
fn read_times(fields: &mut Fields<'_>, meta: &mut Metadata) -> Result<()> {
    let flags = fields.u16()?;
    for (i, shift) in [12, 8, 4].into_iter().enumerate() {
        let flags = flags >> shift;
        if flags & 8 == 0 {
            continue;
        }
        let base = match i {
            0 => meta.modified,
            _ => time::from_dos_u32(fields.u32()?),
        };
        let mut ticks = 0;
        for &byte in fields.take(usize::from(flags & 3))? {
            // Three bytes; the lowest ones may be missing.
            ticks = u32::from(byte) << 16 | ticks >> 8;
        }
        let time = base.and_then(|t| add_ticks(t, flags & 4 != 0, ticks));
        match i {
            0 => meta.modified = time.or(base),
            1 => meta.created = time.or(base),
            _ => meta.accessed = time.or(base),
        }
    }
    Ok(())
}

fn add_ticks(time: Timestamp, one_second: bool, ticks: u32) -> Option<Timestamp> {
    let (seconds, _) = time::to_unix_nanos(time);
    // Hostile archives can have fractions of more than a second.
    let nanos = u64::from(ticks) * 100;
    let seconds = seconds + i64::from(one_second) + (nanos / 1_000_000_000) as i64;
    time::from_unix_nanos(seconds, (nanos % 1_000_000_000) as u32)
}

fn parse_name(raw: &[u8], is_unicode: bool) -> Text {
    let mut legacy = raw;
    if is_unicode {
        match raw.iter().position(|&b| b == 0) {
            None => {
                if let Ok(name) = std::str::from_utf8(raw) {
                    return Text::Unicode(name.to_owned());
                }
            }
            Some(end) => {
                legacy = &raw[..end];
                let name = unicode_name(legacy, &raw[end + 1..]);
                if !name.is_empty() {
                    return Text::Unicode(name);
                }
            }
        }
    }
    Text::Legacy(legacy.to_vec())
}

/// Decode the UTF-16 form of a name, which is stored relative to the `legacy`
/// one.
///
/// The first byte is the common upper byte of many characters. Then follow
/// groups of up to four items, each group preceded by a byte with two bits per
/// item, the first one at the top:
///
/// * 0: a byte, the character itself,
/// * 1: a byte, the lower half of a character with the common upper byte,
/// * 2: two bytes, a character,
/// * 3: a byte with a length minus 2: that many characters equal the legacy
///   name at the same position. If the top bit is set, a second byte is added to
///   each of them, and the common upper byte is used.
fn unicode_name(legacy: &[u8], encoded: &[u8]) -> String {
    let mut fields = Fields::new(encoded);
    let mut units: Vec<u16> = Vec::with_capacity(legacy.len());
    let mut decode = || -> Result<()> {
        let upper = u16::from(fields.u8()?) << 8;
        while !fields.is_empty() {
            let kinds = fields.u8()?;
            for shift in [6, 4, 2, 0] {
                if fields.is_empty() {
                    break;
                }
                match kinds >> shift & 3 {
                    0 => units.push(fields.u8()?.into()),
                    1 => units.push(upper | u16::from(fields.u8()?)),
                    2 => units.push(fields.u16()?),
                    _ => {
                        let len = fields.u8()?;
                        let same = legacy.iter().skip(units.len());
                        let same = same.take(usize::from(len & 0x7f) + 2);
                        if len & 0x80 == 0 {
                            units.extend(same.map(|&b| u16::from(b)));
                        } else {
                            let add = fields.u8()?;
                            units.extend(same.map(|&b| upper | u16::from(b.wrapping_add(add))));
                        }
                    }
                }
            }
        }
        Ok(())
    };
    // A damaged name is better than none.
    let _ = decode();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names from an archive made with WinRAR on a Japanese computer.
    #[test]
    fn names_in_the_compressed_notation() {
        let short = b"\x95\x5c\x82\xbe\x82\xe6\x00\x88hh\x600\x880";
        assert_eq!(parse_name(short, true), Text::Unicode("表だよ".to_owned()));
        let long = b"\x95\x5c\x82\xbe\x82\xe6\x5c\x8a\xbf\x8e\x9a\x92\xb7\x82\xa2\x83t\x83\
            \x40\x83C\x83\x8b\x96\xbclong-filename-in-\x8a\xbf\x8e\x9a.txt\
            \x00\x88hh\x600\x880\x5c\xaa\x22oW\x5bw\x95D0\xaa\xd50\xa10\xa40\xeb0\
            \x80\x0dTlon\x00g-fi\x00lena\x00me-i\x0an-\x22oW\x5b\x00.txt";
        let name = "表だよ\\漢字長いファイル名long-filename-in-漢字.txt";
        assert_eq!(parse_name(long, true), Text::Unicode(name.to_owned()));
    }

    #[test]
    fn names_that_repeat_the_legacy_one() {
        let name = |encoded: &[u8]| unicode_name(b"name.txt", encoded);
        // Five characters as they are, then one of its own and the rest.
        assert_eq!(name(&[0, 0b1110_1100, 3, 0x00, 0xac, 0]), "name.가xt");
        // The same with a distance to each character.
        assert_eq!(name(&[0x04, 0b1100_0000, 0x82, 0xd0]), "обне");
        // It cannot be longer than the legacy name.
        assert_eq!(name(&[0, 0b1100_0000, 0x7f]), "name.txt");
        assert_eq!(name(&[0, 0b1000_0000, 0xac]), "");
    }

    #[test]
    fn names_without_the_notation() {
        let utf8 = "한글.txt";
        assert_eq!(
            parse_name(utf8.as_bytes(), true),
            Text::Unicode(utf8.to_owned())
        );
        // The flag is wrong or the name is damaged.
        for (raw, is_unicode) in [
            (&b"\xc7\xd1"[..], true),
            (b"plain", false),
            (b"plain\0", true),
        ] {
            let legacy = raw.strip_suffix(b"\0").unwrap_or(raw);
            let expected = Text::Legacy(legacy.to_vec());
            assert_eq!(parse_name(raw, is_unicode), expected);
        }
    }

    /// Two files from an archive made with WinRAR, and the times that the
    /// official program shows for them.
    #[test]
    fn times_with_fractions_of_a_second() {
        // Of a day in August 2011 in the local time zone.
        let at = |day: u16, [hour, minute, second]: [i64; 3], ticks: u32| {
            let midnight = time::from_dos(0x3f00 | day, 0).unwrap();
            let seconds = (hour * 60 + minute) * 60 + second;
            time::from_unix_nanos(time::to_unix_nanos(midnight).0 + seconds, ticks * 100)
        };
        let times = |dos_time: u32, extended: &[u8]| {
            let mut meta = Metadata {
                modified: time::from_dos_u32(dos_time),
                ..Metadata::default()
            };
            read_times(&mut Fields::new(extended), &mut meta).unwrap();
            [meta.modified, meta.created, meta.accessed]
        };
        let text = [
            0xb0, 0xbf, 0x53, 0xe1, 0x0b, 0x63, 0x61, 0x12, 0x3f, 0xe3, 0x9d, 0x06, 0x6c, 0x61,
            0x12, 0x3f, 0x53, 0xe1, 0x0b,
        ];
        let expected = [
            at(18, [12, 11, 24], 778_579),
            at(18, [12, 11, 7], 433_635),
            at(18, [12, 11, 24], 778_579),
        ];
        assert_eq!(times(0x3f12_616c, &text), expected);
        let shortcut = [
            0xf0, 0xff, 0xe3, 0x79, 0x17, 0xb8, 0x61, 0x12, 0x3f, 0xb3, 0x02, 0x04, 0x5d, 0x4c,
            0x17, 0x3f, 0xb2, 0x89, 0x89,
        ];
        let expected = [
            at(18, [12, 14, 15], 1_538_531),
            at(18, [12, 13, 49], 262_835),
            at(23, [9, 34, 59], 9_013_682),
        ];
        assert_eq!(times(0x3f12_61c7, &shortcut), expected);

        // Low bytes that are zero may be left out, and so may be later times.
        let [modified, created, accessed] = times(0x3f12_61c7, &[0x00, 0x90, 0x80]);
        assert_eq!(modified, at(18, [12, 14, 14], 0x80_0000));
        assert_eq!((created, accessed), (None, None));
    }
}
