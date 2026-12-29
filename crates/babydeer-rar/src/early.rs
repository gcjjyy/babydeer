//! The headers used by DOS RAR before 1.5.
//!
//! Layout and rolling checksum from the [PSX-SPX format description](https://psx-spx.consoledev.net/dev/ps1/cdr/cdromfileformats/compression/#rar-v13-march-1994-used-only-in-rar-1402).
//! Split and solid flags verified against DOS RAR 1.402. The data uses the
//! same adaptive compression as RAR 1.5 but a different cipher and checksum.

use babydeer_core::{
    EntryKind, Error, Metadata, Result,
    source::{SharedSource, SourceExt},
    time,
};

use crate::{
    archive::{Check, Codec, Encryption, FileHeader, Member, Part, ShortCheck, Text},
    crypto::Legacy,
    fields::Fields,
    headers::{End, Scan},
    volume::Naming,
};

pub(crate) const MAGIC: &[u8] = b"RE~^";
const FIXED: usize = 21;

const VOLUME: u8 = 1;
const SOLID: u8 = 8;

const SPLIT_BEFORE: u8 = 1;
const SPLIT_AFTER: u8 = 2;
const ENCRYPTED: u8 = 4;
const COMMENT: u8 = 8;

pub(crate) fn is_volume(head: &[u8]) -> bool {
    matches!(head.strip_prefix(MAGIC), Some([_, _, flags, ..]) if flags & VOLUME != 0)
}

pub(crate) fn scan(scan: &mut Scan<'_>, source: &SharedSource, volume: usize) -> Result<End> {
    let bytes = source.read_vec_at(4, 3)?;
    let mut main = Fields::new(&bytes);
    let mut at = u64::from(main.u16()?);
    let flags = main.u8()?;
    if at < 7 || at > source.size() {
        return Err(Error::corrupt("invalid early RAR archive header"));
    }
    let split = flags & VOLUME != 0;
    if volume > 0 && !split {
        return Err(Error::corrupt("the next RAR file is not a volume"));
    }
    if split && volume == 0 {
        scan.check_name()?;
    }
    scan.naming = Naming::Extension;
    scan.out.backslashes = true;
    scan.out.solid |= flags & SOLID != 0;
    while at < source.size() {
        scan.ctx.check_cancelled()?;
        let (mut header, mut part) = match parse(source, at, volume, scan.out.solid) {
            Err(error) if scan.out.last_file().is_some() && !error.is_fatal() => {
                scan.out.problem(error)?;
                break;
            }
            result => result?,
        };
        if !split && (header.split_before || header.split_after) {
            return Err(Error::corrupt("split file in a single early RAR archive"));
        }
        at = part.range.end;
        if at > source.size() {
            let error = Error::truncated("missing early RAR file data");
            scan.out.problem(error.clone())?;
            header.member.cut = Some(error);
            part.range.end = source.size();
        }
        scan.out.file(header, part, scan.ctx)?;
    }
    Ok(if split { End::Perhaps } else { End::Last })
}

fn parse(source: &SharedSource, at: u64, volume: usize, solid: bool) -> Result<(FileHeader, Part)> {
    let head = source.read_vec_at(at, FIXED)?;
    let mut f = Fields::new(&head);
    let packed = u64::from(f.u32()?);
    let size = u64::from(f.u32()?);
    let expected = f.u16()?;
    let len = usize::from(f.u16()?);
    let (clock, date) = (f.u16()?, f.u16()?);
    let attributes = f.u8()?;
    let flags = f.u8()?;
    let version = f.u8()?;
    let name_len = usize::from(f.u8()?);
    let method = f.u8()?;
    if len < FIXED + name_len || name_len == 0 || version > 2 {
        return Err(Error::corrupt("invalid early RAR file header"));
    }
    let start = at
        .checked_add(len as u64)
        .ok_or_else(|| Error::corrupt("invalid early RAR header size"))?;
    let end = start
        .checked_add(packed)
        .ok_or_else(|| Error::corrupt("invalid early RAR size"))?;
    let variable = source.read_vec_at(at + FIXED as u64, len - FIXED)?;
    let mut data = Fields::new(&variable);
    if flags & COMMENT != 0 {
        let comment_size = usize::from(data.u16()?);
        data.take(comment_size)?;
    }
    let name = data.take(name_len)?.to_vec();
    if name.contains(&0) {
        return Err(Error::corrupt("invalid early RAR filename"));
    }
    let folder = attributes & 0x10 != 0;
    if folder && (size != 0 || packed != 0) {
        return Err(Error::corrupt("early RAR directory contains file data"));
    }
    let meta = Metadata {
        kind: if folder {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        modified: time::from_dos(date, clock),
        dos_attributes: Some(attributes.into()),
        ..Metadata::default()
    };
    let split_before = flags & SPLIT_BEFORE != 0;
    let split_after = flags & SPLIT_AFTER != 0;
    let codec = match method {
        0 => None,
        1..=5 if version == 2 => Some(Codec::Rar15),
        _ => Some(Codec::Unknown(method)),
    };
    let encryption = if flags & ENCRYPTED != 0 {
        Encryption::Legacy(Legacy::Rar13)
    } else {
        Encryption::None
    };
    let header = FileHeader {
        name: Text::Legacy(name),
        link: None,
        meta,
        level: method,
        member: Member {
            size: Some(size),
            codec,
            dictionary: 1 << 16,
            solid,
            encryption,
            // Earlier volumes carry an intermediate sum of the unpacked
            // file. Only the final sum covers a known amount of output.
            check: Check {
                short: (!split_after).then_some(ShortCheck::Rolling(expected)),
                ..Check::default()
            },
            ..Member::default()
        },
        comment: None,
        split_before,
        split_after,
    };
    Ok((
        header,
        Part {
            volume,
            range: start..end,
            check: Check::default(),
        },
    ))
}
