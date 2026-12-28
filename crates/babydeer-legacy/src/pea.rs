//! PEA, the own format of PeaZip.
//!
//! Based on the [specification](https://peazip.github.io/pea-file-format.html) 1.6 by Giorgio
//! Tani, which is in the public domain. The numbers of the algorithms, and what a checksum
//! covers, were found out with archives made by PeaZip. Numbers are little-endian:
//!
//! ```text
//! 0   ea, version 1, revision
//! 3   algorithm for the checksum at the end of each volume
//! 5   system: 10 to 1f for Windows, where folders are separated by backslashes
//! 6   10 if times are in the format of MS-DOS, otherwise they are those of Unix
//! 7   1 if names are UTF-8
//! 10  00 00 "POD" 00
//! 16  compression: 0 none, 1 to 3 zlib
//! 18  algorithm for the checksum of everything, or a cipher from 30 on
//! 19  algorithm for the checksum of each file
//! 20  only with compression: length of a block u32
//! ```
//!
//! Then there are the files and folders, followed by `00 00 "EOA" 00` and the checksum of
//! all that precedes it:
//!
//! ```text
//! 0   length of the path u16, complete path, which ends with a slash if it is a folder
//!     time u32, attributes u32
//!     only files: size u64, content
//!     checksum of all these fields and the content
//! ```
//!
//! A block of compressed content has its packed length u32 in front, and is stored as it is
//! if that does not make it shorter. The unpacked length of the last block follows. The
//! checksum covers both kinds of lengths, but the content as it is when unpacked.

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use babydeer_core::{
    charset::NameDecoder,
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, EntryKind, Metadata},
    error::{Error, ErrorCode, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    mapped::{Extents, Piece},
    reader::ArchiveReader,
    source::{ConcatSource, SharedSource, Source, SourceExt},
    time,
};
use flate2::read::ZlibDecoder;
use md5::Md5;
use sha1::Sha1;
use sha2::{Sha256, Sha512, digest::DynDigest};
use sha3::{Sha3_256, Sha3_512};

use crate::{
    fields::Fields,
    members::{MemberReader, Members},
    peek::Peeker,
    unpack::{Step, Unpacked, corrupt},
};

static FORMAT: FormatInfo = FormatInfo {
    id: "pea",
    name: "PEA",
    extensions: &["pea"],
    mime_types: &["application/x-pea"],
    write: None,
};

const MAGIC: [u8; 2] = [0xea, 1];
const STREAM: &[u8] = b"\0\0POD\0";
const STREAM_AT: usize = 10;
const HEADER_LEN: usize = 20;
const END: &[u8] = b"EOA\0";
const FIRST_CIPHER: u8 = 0x30;

#[derive(Debug)]
pub(crate) struct Pea;

impl FormatHandler for Pea {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        is_first_volume(probe.head).then_some((&FORMAT, Confidence::CERTAIN))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        open(input, options, ctx)
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        let (_, number, _) = volume_name(path)?;
        let mut head = [0; HEADER_LEN];
        let mut file = std::fs::File::open(path).ok()?;
        let is_first = file.read_exact(&mut head).is_ok() && is_first_volume(&head);
        (number > 1 && !is_first).then(|| volume_path(path, 1))?
    }
}

fn is_first_volume(head: &[u8]) -> bool {
    head.starts_with(&MAGIC) && head.get(STREAM_AT..).is_some_and(|h| h.starts_with(STREAM))
}

/// `x`, 2 and `pea` for `x.000002.pea`.
fn volume_name(path: &Path) -> Option<(&str, u32, &str)> {
    let (name, extension) = path.file_name()?.to_str()?.rsplit_once('.')?;
    let (stem, digits) = name.rsplit_once('.')?;
    let is_volume = extension.eq_ignore_ascii_case(FORMAT.extensions[0])
        && digits.len() == 6
        && digits.bytes().all(|b| b.is_ascii_digit());
    is_volume.then_some((stem, digits.parse().ok()?, extension))
}

fn volume_path(any: &Path, number: u32) -> Option<PathBuf> {
    let (stem, _, extension) = volume_name(any)?;
    Some(any.with_file_name(format!("{stem}.{number:06}.{extension}")))
}

/// How many bytes a checksum has.
fn checksum_len(algorithm: u8) -> Result<u64> {
    Ok(match algorithm {
        0 => 0,
        1 | 2 => 4,
        3 => 8,
        16 => 16,
        17 | 18 => 20,
        19 | 22 | 24 => 32,
        20 | 21 | 23 | 25 => 64,
        _ => {
            let error = format!("unknown checksum {algorithm} of PEA");
            return Err(Error::unsupported_method(error));
        }
    })
}

enum Checksum {
    Adler32 { a: u32, b: u32 },
    Crc32(crc32fast::Hasher),
    Crc64(u64),
    Hash(Box<dyn DynDigest + Send>),
}

impl Checksum {
    /// `None` if there is no checksum, or if it is one that is not verified here: RIPEMD-160,
    /// Whirlpool and BLAKE2, which hardly anybody chooses.
    fn new(algorithm: u8) -> Option<Self> {
        Some(match algorithm {
            1 => Checksum::Adler32 { a: 1, b: 0 },
            2 => Checksum::Crc32(crc32fast::Hasher::new()),
            3 => Checksum::Crc64(!0),
            16 => Checksum::Hash(Box::new(Md5::default())),
            18 => Checksum::Hash(Box::new(Sha1::default())),
            19 => Checksum::Hash(Box::new(Sha256::default())),
            20 => Checksum::Hash(Box::new(Sha512::default())),
            22 => Checksum::Hash(Box::new(Sha3_256::default())),
            23 => Checksum::Hash(Box::new(Sha3_512::default())),
            _ => return None,
        })
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Checksum::Adler32 { a, b } => {
                for &byte in data {
                    *a = (*a + u32::from(byte)) % 65_521;
                    *b = (*b + *a) % 65_521;
                }
            }
            Checksum::Crc32(hasher) => hasher.update(data),
            Checksum::Crc64(crc) => {
                for &byte in data {
                    *crc = *crc << 8 ^ CRC64[usize::from((*crc >> 56) as u8 ^ byte)];
                }
            }
            Checksum::Hash(hasher) => hasher.update(data),
        }
    }

    fn is(self, expected: &[u8]) -> bool {
        match self {
            Checksum::Adler32 { a, b } => (b << 16 | a).to_le_bytes() == expected,
            Checksum::Crc32(hasher) => hasher.finalize().to_le_bytes() == expected,
            Checksum::Crc64(crc) => (!crc).to_le_bytes() == expected,
            Checksum::Hash(hasher) => *hasher.finalize() == *expected,
        }
    }
}

/// For the CRC with the polynomial of ECMA-182 that begins with the highest bit.
const CRC64: [u64; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        let mut crc = (i as u64) << 56;
        let mut bit = 0;
        while bit < 8 {
            let next = crc << 1;
            crc = if crc >> 63 == 0 {
                next
            } else {
                next ^ 0x42f0_e1eb_a9ea_3693
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// An archive or a volume that ends with its own checksum.
struct Whole {
    source: SharedSource,
    algorithm: u8,
}

impl Whole {
    fn is_intact(&self, ctx: &Ctx) -> Result<bool> {
        const STEP: usize = 1 << 20;
        let Some(mut checksum) = Checksum::new(self.algorithm) else {
            return Ok(true);
        };
        let len = self
            .source
            .size()
            .checked_sub(checksum_len(self.algorithm)?);
        let len = len.ok_or_else(|| Error::truncated("the checksum of the archive is missing"))?;
        let mut data = self.source.cursor_at(0, len);
        let mut part = vec![0; STEP];
        loop {
            ctx.check_cancelled()?;
            match data.read(&mut part)? {
                0 => break,
                n => checksum.update(&part[..n]),
            }
        }
        Ok(checksum.is(&self.source.read_up_to_at(len, 64)?))
    }
}

struct Member {
    path: Vec<u8>,
    time: u32,
    attributes: u32,
    /// `None` for folders.
    size: Option<u64>,
    /// Where its record begins, where its content does, and where its checksum is.
    start: u64,
    data: u64,
    end: u64,
}

struct Archive {
    source: SharedSource,
    /// Length of the blocks, `None` if nothing is compressed.
    block_len: Option<u32>,
    /// For the checksum of each file.
    algorithm: u8,
    members: Vec<Member>,
    /// What has to be intact because the files have no checksums of their own.
    wholes: Vec<Whole>,
    are_wholes_intact: OnceLock<bool>,
}

impl Archive {
    /// Find all members. Those in front of an error are there.
    fn read_members(&mut self, mut at: u64, separator: u8, ctx: &Ctx) -> Result<()> {
        let file = &mut Peeker::new(Arc::clone(&self.source));
        let checksum_len = checksum_len(self.algorithm)?;
        while let Some(member) = read_member(file, at, separator)? {
            let (data, size) = (member.data, member.size);
            self.members.push(member);
            ctx.limits().check_entries(self.members.len() as u64)?;
            let end = end_of(file, data, size.unwrap_or(0), self.block_len, ctx)?;
            if let Some(member) = self.members.last_mut() {
                member.end = end;
            }
            if size.is_none() {
                self.check_folder(at, data)?;
            }
            at = end.saturating_add(checksum_len);
        }
        Ok(())
    }

    /// The checksum with everything in front of the content.
    fn checksum(&self, start: u64, data: u64) -> Result<Option<Checksum>> {
        let Some(mut checksum) = Checksum::new(self.algorithm) else {
            return Ok(None);
        };
        // A path has less than 64 KB.
        checksum.update(&self.source.read_vec_at(start, (data - start) as usize)?);
        Ok(Some(checksum))
    }

    fn check_folder(&self, start: u64, end: u64) -> Result<()> {
        let Some(checksum) = self.checksum(start, end)? else {
            return Ok(());
        };
        let expected = self
            .source
            .read_vec_at(end, checksum_len(self.algorithm)? as usize)?;
        match checksum.is(&expected) {
            true => Ok(()),
            false => Err(Error::corrupt(
                "the record of a folder has the wrong checksum",
            )),
        }
    }

    fn are_wholes_intact(&self, ctx: &Ctx) -> Result<bool> {
        if let Some(known) = self.are_wholes_intact.get() {
            return Ok(*known);
        }
        let mut are_intact = true;
        for whole in &self.wholes {
            are_intact &= whole.is_intact(ctx)?;
        }
        Ok(*self.are_wholes_intact.get_or_init(|| are_intact))
    }
}

/// The record at `start`, or `None` at the end of the archive.
fn read_member(file: &mut Peeker, start: u64, separator: u8) -> Result<Option<Member>> {
    let incomplete = || Error::corrupt("a record is incomplete");
    let len = Fields(file.get(start, 2)?).u16().ok_or_else(incomplete)?;
    if len == 0 {
        return match file.get(start.saturating_add(2), END.len())? == END {
            true => Ok(None),
            false => Err(Error::corrupt("there is no file where one should be")),
        };
    }
    let head_len = 2 + usize::from(len) + 8;
    let mut fields = Fields(file.get(start, head_len)?);
    let mut parse = || {
        fields.u16()?;
        Some((
            fields.bytes(len.into())?.to_vec(),
            fields.u32()?,
            fields.u32()?,
        ))
    };
    let (path, time, attributes) = parse().ok_or_else(incomplete)?;
    let mut data = start + head_len as u64;
    let mut size = None;
    if path.last() != Some(&separator) {
        size = Some(Fields(file.get(data, 8)?).u64().ok_or_else(incomplete)?);
        data += 8;
    }
    Ok(Some(Member {
        path,
        time,
        attributes,
        size,
        start,
        data,
        end: data,
    }))
}

/// Where the content of a file ends.
fn end_of(
    file: &mut Peeker,
    data: u64,
    size: u64,
    block_len: Option<u32>,
    ctx: &Ctx,
) -> Result<u64> {
    let Some(block_len) = block_len.filter(|_| size > 0) else {
        return Ok(data.saturating_add(size));
    };
    let mut at = data;
    for _ in 0..size.div_ceil(block_len.into()) {
        ctx.check_cancelled()?;
        let len = Fields(file.get(at, 4)?).u32().unwrap_or_default();
        at += 4 + u64::from(len);
    }
    Ok(at + 4)
}

fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Box<dyn ArchiveReader>> {
    let head = input.source.read_vec_at(0, HEADER_LEN)?;
    let [of_volumes, of_stream, of_files] = [head[3], head[18], head[19]];
    if of_stream >= FIRST_CIPHER {
        return Err(Error::unsupported_method(
            "encrypted PEA archives are not supported",
        ));
    }
    let is_windows = head[5] >> 4 == 1;
    let has_dos_times = head[6] == 0x10;

    let mut paths: Vec<PathBuf> = input.path.iter().cloned().collect();
    let mut missing = None;
    if let Some(first) = &input.path
        && let Some((_, 1, _)) = volume_name(first)
    {
        let mut later = (2..).map_while(|number| volume_path(first, number));
        missing = later.find(|path| {
            let exists = path.is_file();
            if exists {
                paths.push(path.clone());
            }
            !exists
        });
    }
    let all = match paths.len() {
        0 | 1 => ConcatSource::new(vec![Arc::clone(&input.source)]),
        _ => ConcatSource::from_files(&paths)?,
    };
    let ends = (1..).map_while(|index| all.part_start(index));
    let ends: Vec<u64> = ends.chain([all.size()]).collect();
    let all: SharedSource = Arc::new(all);
    let mut volumes = Vec::new();
    let mut pieces = Vec::new();
    let mut start = 0;
    for end in ends {
        volumes.push(Whole {
            source: all.slice(start, end - start)?,
            algorithm: of_volumes,
        });
        let len = (end - start).checked_sub(checksum_len(of_volumes)?);
        let len = len.ok_or_else(|| Error::truncated("a volume is too short"))?;
        pieces.push(Piece::Data { at: start, len });
        start = end;
    }
    let source: SharedSource = Arc::new(Extents::new(all, pieces)?);

    let mut at = HEADER_LEN as u64;
    let block_len = match head[16] {
        0 => None,
        1..=3 => {
            let len = Fields(&source.read_vec_at(at, 4)?)
                .u32()
                .filter(|&len| len > 0);
            let len = len.ok_or_else(|| Error::corrupt("the length of blocks is missing"))?;
            // A block and its packed form.
            ctx.limits().check_decoder_memory(2 * u64::from(len))?;
            at += 4;
            Some(len)
        }
        other => {
            let error = format!("unknown compression {other} of PEA");
            return Err(Error::unsupported_method(error));
        }
    };
    let stream = Whole {
        source: Arc::clone(&source),
        algorithm: of_stream,
    };
    let is_verified = |algorithm| Checksum::new(algorithm).is_some();
    let mut archive = Archive {
        source,
        block_len,
        algorithm: of_files,
        members: Vec::new(),
        wholes: match (is_verified(of_files), is_verified(of_stream)) {
            (true, _) => Vec::new(),
            (false, true) => vec![stream],
            (false, false) => volumes,
        },
        are_wholes_intact: OnceLock::new(),
    };
    let separator = if is_windows { b'\\' } else { b'/' };
    let mut damaged = false;
    if let Err(e) = archive.read_members(at, separator, ctx) {
        let e = match missing {
            Some(path) if e.code() == ErrorCode::Truncated => {
                let error = "a volume of the archive is missing";
                Error::new(ErrorCode::MissingVolume, error).with_path(path)
            }
            _ => e,
        };
        if !options.lenient || e.is_fatal() {
            return Err(e);
        }
        damaged = true;
    }
    if options.lenient {
        // Every file may be the damaged one, and all of them are wanted.
        damaged |= !archive.are_wholes_intact(ctx).unwrap_or(false);
        archive.wholes.clear();
        archive.are_wholes_intact = OnceLock::new();
    }

    let is_utf8 = head[7] == 1;
    let paths_in_archive = archive.members.iter().map(|member| &member.path[..]);
    let names = NameDecoder::new(
        paths_in_archive,
        options.encoding,
        options.locale.as_deref(),
    );
    let decode = |member: &Member| {
        let path = match std::str::from_utf8(&member.path) {
            Ok(path) if is_utf8 => path.to_owned(),
            _ => names.decode(&member.path),
        };
        match is_windows {
            true => path.replace('\\', "/"),
            false => path,
        }
    };
    let decoded: Vec<String> = archive.members.iter().map(decode).collect();
    let common = common_folder(&decoded).len();
    let entries: Vec<Entry> = decoded
        .iter()
        .zip(&archive.members)
        .enumerate()
        .map(|(index, (path, member))| Entry {
            index,
            path: path[common..].trim_end_matches('/').to_owned(),
            meta: Metadata {
                kind: match member.size {
                    Some(_) => EntryKind::File,
                    None => EntryKind::Directory,
                },
                modified: match has_dos_times {
                    true => time::from_dos_u32(member.time),
                    false => time::from_unix(member.time.into()),
                },
                dos_attributes: is_windows.then_some(member.attributes),
                ..Metadata::default()
            },
            size: member.size,
            packed_size: member.size.map(|_| member.end - member.data),
            method: member.size.map(|_| match block_len {
                None => "Store".into(),
                Some(_) => "Deflate".into(),
            }),
            raw_path: (!is_utf8 && !member.path.is_ascii()).then(|| member.path.clone()),
            ..Entry::default()
        })
        .collect();
    let info = ArchiveInfo {
        name_encoding: entries
            .iter()
            .any(|entry| entry.raw_path.is_some())
            .then(|| names.code_page().label()),
        volumes: if paths.len() > 1 { paths } else { Vec::new() },
        damaged,
        ..ArchiveInfo::default()
    };
    Ok(Box::new(MemberReader::new(info, entries, archive)))
}

/// The folder that everything is in. PeaZip stores where the files were on the disk, which
/// does not matter to anybody else.
fn common_folder(paths: &[String]) -> &str {
    fn parent(path: &str) -> &str {
        let path = path.trim_end_matches('/');
        &path[..path.rfind('/').map_or(0, |at| at + 1)]
    }
    let mut common = paths.first().map_or("", |path| parent(path));
    for path in paths {
        while !path.starts_with(common) || path.trim_end_matches('/').len() < common.len() {
            common = parent(common);
        }
    }
    common
}

impl Members for Archive {
    fn open<'a>(&'a self, entry: &Entry, ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>> {
        let Some(member) = self.members.get(entry.index) else {
            return Err(Error::internal("an entry without a member"));
        };
        if !self.are_wholes_intact(ctx)? {
            let error =
                "the archive has the wrong checksum, and nothing tells which file is damaged";
            return Err(Error::checksum(error));
        }
        Ok(Box::new(Unpacked::new(Content {
            source: &self.source,
            at: member.data,
            left: member.size.unwrap_or(0),
            block_len: self.block_len,
            checksum: self.checksum(member.start, member.data)?,
            checksum_len: checksum_len(self.algorithm)? as usize,
        })))
    }
}

struct Content<'a> {
    source: &'a SharedSource,
    at: u64,
    left: u64,
    block_len: Option<u32>,
    checksum: Option<Checksum>,
    checksum_len: usize,
}

impl Content<'_> {
    fn next(&mut self, len: usize) -> io::Result<Vec<u8>> {
        let data = self.source.read_vec_at(self.at, len)?;
        self.at += len as u64;
        Ok(data)
    }

    fn next_len(&mut self) -> io::Result<u32> {
        let bytes = self.next(4)?;
        self.add(&bytes);
        Ok(Fields(&bytes).u32().unwrap_or_default())
    }

    fn add(&mut self, data: &[u8]) {
        if let Some(checksum) = &mut self.checksum {
            checksum.update(data);
        }
    }

    fn unpack_block(&mut self, len: usize, out: &mut Vec<u8>) -> io::Result<()> {
        let packed_len = self.next_len()? as usize;
        if packed_len > len {
            return Err(corrupt("a block is longer than its content"));
        }
        let packed = self.next(packed_len)?;
        if packed_len == len {
            out.extend(packed);
            return Ok(());
        }
        let start = out.len();
        let mut decoder = ZlibDecoder::new(&packed[..]).take(len as u64 + 1);
        let result = decoder.read_to_end(out);
        result.map_err(|e| Error::corrupt("a block is damaged").with_source(e))?;
        match out.len() - start == len {
            true => Ok(()),
            false => Err(corrupt("a block has not the length it should have")),
        }
    }
}

impl Step for Content<'_> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        const STORED_LEN: u32 = 1 << 16;
        if self.left == 0 {
            if let Some(checksum) = self.checksum.take()
                && !checksum.is(&self.next(self.checksum_len)?)
            {
                return Err(Error::checksum("the checksum of the file is wrong").into());
            }
            return Ok(false);
        }
        let start = out.len();
        let len = self.left.min(self.block_len.unwrap_or(STORED_LEN).into()) as usize;
        match self.block_len {
            None => out.extend(self.next(len)?),
            Some(_) => self.unpack_block(len, out)?,
        }
        self.add(&out[start..]);
        self.left -= len as u64;
        if self.left == 0 && self.block_len.is_some() {
            // The length of the last block, which is known already.
            self.next_len()?;
        }
        Ok(true)
    }
}
