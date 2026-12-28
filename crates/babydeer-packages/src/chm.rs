//! CHM, the compiled help files of Windows.
//!
//! Source: Matthew T. Russotto, "Microsoft's HTML Help (.chm) format"
//! (<https://www.russotto.net/chm/chmformat.html>).
//!
//! # Layout
//!
//! All numbers are little-endian, unless something else is said.
//!
//! | Header | |
//! |---|---|
//! | 0 | `ITSF` |
//! | 4 u32 | version, 2 or 3 |
//! | 8 u32 | length of the header |
//! | 20 u32 | language |
//! | 72 u64, u64 | offset and length of the directory |
//! | 88 u64 | offset of the content, in version 2 the end of the directory |
//!
//! | Directory | |
//! |---|---|
//! | 0 | `ITSP` |
//! | 8 u32 | length of this header; the chunks follow |
//! | 16 u32 | length of a chunk |
//! | 44 u32 | number of chunks |
//!
//! Chunks that begin with `PMGL` list files, others are an index for searching by name. After
//! the signature comes the length of the unused area at the end (u32). From byte 20 on there
//! are the entries: length of the name, name in UTF-8, section, offset and length. These
//! numbers consist of groups of 7 bits, the highest first, and in all bytes but the last the
//! highest bit is set.
//!
//! Section 0 is the content as it is. Section 1 is packed, and is a file of section 0
//! itself: `Content` in the folder `::DataSpace/Storage/MSCompressed/`. Next to it are:
//!
//! * `ControlData`: from byte 4 on `LZXC`, u32 version, and u32 how often the compressor begins
//!   all over again and u32 size of the window, both in units of 32 KiB (in version 1: bytes)
//! * `Transform/{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}/InstanceData/ResetTable`: at 4 u32
//!   number of positions, at 12 u32 length of the header, at 16 u64 length of the unpacked data.
//!   The positions follow, u64 where each 32 KiB of unpacked data begin in `Content`.
//!
//! The data is packed with [LZX](babydeer_codecs::lzx) and filled up to a multiple of 32 KiB.
//!
//! Names of files begin with a slash. After it, `#` and `$` stand for tables of the help
//! viewer. They are of no use for anybody else, so that they are not shown.

use std::sync::Arc;

use babydeer_codecs::lzx;
use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Metadata, Result,
    charset::{CodePage, NameDecoder},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    mapped::Blocks,
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
};

use crate::fields::Fields;

const MAGIC: &[u8] = b"ITSF";
const STORAGE: &[u8] = b"::DataSpace/Storage/MSCompressed/";
const RESET_TABLE: &[u8] =
    b"Transform/{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}/InstanceData/ResetTable";
const FRAME_LEN: u32 = lzx::FRAME_LEN as u32;

/// Chunks have 4096 bytes.
const MAX_CHUNK_LEN: u32 = 1 << 20;
/// The table for a file of many gigabytes.
const MAX_TABLE_LEN: u64 = 64 << 20;

/// Help files.
#[derive(Debug)]
pub(crate) struct Chm;

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "chm",
    name: "Compiled help file",
    extensions: &["chm", "chw"],
    mime_types: &["application/vnd.ms-htmlhelp"],
    write: None,
}];

impl FormatHandler for Chm {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let mut fields = Fields(probe.head);
        let is_magic = fields.bytes(4)? == MAGIC;
        let is_version = (1..=9).contains(&fields.u32()?);
        (is_magic && is_version).then_some((&FORMATS[0], Confidence::CERTAIN))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let help = Help::open(&input.source, options, ctx)?;
        Ok(Box::new(ChmReader(Arc::new(help))))
    }
}

/// A file in the directory.
struct File {
    name: Vec<u8>,
    section: u64,
    offset: u64,
    len: u64,
}

/// What the header says.
struct Header {
    directory: u64,
    directory_len: u64,
    content: u64,
}

impl Header {
    fn read(source: &SharedSource) -> Result<Self> {
        const LEN: usize = 88;
        let head = source.read_vec_at(0, LEN)?;
        let version = Fields(&head[4..]).u32().unwrap_or(0);
        if !(2..=3).contains(&version) {
            let message = format!("version {version} of help files is not known");
            return Err(Error::unsupported_format(message));
        }
        let mut fields = Fields(&head[72..]);
        let directory = fields.u64().unwrap_or(0);
        let directory_len = fields.u64().unwrap_or(0);
        let content = match version {
            2 => directory.checked_add(directory_len),
            _ => Fields(&source.read_vec_at(LEN as u64, 8)?).u64(),
        };
        let content = content.ok_or_else(|| Error::corrupt("the help file has no content"))?;
        Ok(Header {
            directory,
            directory_len,
            content,
        })
    }
}

/// A number of the directory. Those above 2^63 are damage.
fn number(fields: &mut Fields<'_>) -> Option<u64> {
    let mut number = 0u64;
    for _ in 0..9 {
        let byte = fields.u8()?;
        number = number << 7 | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Some(number);
        }
    }
    None
}

/// The files of a chunk, up to the first one that is damaged.
fn read_chunk(chunk: &[u8], files: &mut Vec<File>) -> Result<()> {
    let mut fields = Fields(chunk);
    if fields.bytes(4) != Some(b"PMGL") {
        return Ok(());
    }
    let unused = fields.u32().unwrap_or(u32::MAX) as usize;
    let end = chunk.len().checked_sub(unused);
    let entries = end.and_then(|end| chunk.get(20..end));
    let damaged = || Error::corrupt("the directory of the help file is damaged");
    let mut fields = Fields(entries.ok_or_else(damaged)?);
    while !fields.0.is_empty() {
        let mut file = || {
            let len = number(&mut fields)?;
            Some(File {
                name: fields.bytes(len.try_into().ok()?)?.to_vec(),
                section: number(&mut fields)?,
                offset: number(&mut fields)?,
                len: number(&mut fields)?,
            })
        };
        files.push(file().ok_or_else(damaged)?);
    }
    Ok(())
}

fn read_directory(
    source: &SharedSource,
    header: &Header,
    damaged: &mut Option<Error>,
    ctx: &Ctx,
) -> Result<Vec<File>> {
    let head = source.read_vec_at(header.directory, 48)?;
    let mut fields = Fields(&head);
    let is_magic = fields.bytes(4) == Some(b"ITSP");
    fields.u32();
    let head_len = fields.u32().unwrap_or(0);
    fields.u32();
    let chunk_len = fields.u32().unwrap_or(0);
    if !is_magic || !(32..=MAX_CHUNK_LEN).contains(&chunk_len) {
        return Err(Error::corrupt("the help file has no directory"));
    }
    let count = Fields(&head[44..]).u32().unwrap_or(0);
    let room = header.directory_len.saturating_sub(head_len.into()) / u64::from(chunk_len);

    let mut files = Vec::new();
    for index in 0..u64::from(count).min(room) {
        ctx.check_cancelled()?;
        let at = u64::from(head_len) + index * u64::from(chunk_len);
        let at = header.directory.checked_add(at);
        let at = at.ok_or_else(|| Error::corrupt("the help file has no directory"))?;
        let chunk = match source.read_vec_at(at, chunk_len as usize) {
            Ok(chunk) => chunk,
            // There may be billions that are not there either.
            Err(e) => {
                damaged.get_or_insert(e);
                break;
            }
        };
        if let Err(e) = read_chunk(&chunk, &mut files) {
            damaged.get_or_insert(e);
        }
        ctx.limits().check_entries(files.len() as u64)?;
    }
    Ok(files)
}

/// The packed section, and in blocks of which size it can be unpacked.
struct Packed {
    source: SharedSource,
    interval: u64,
}

struct Help {
    info: ArchiveInfo,
    entries: Vec<Entry>,
    /// Section and offset of each entry.
    places: Vec<(u64, u64)>,
    content: SharedSource,
    packed: Result<Packed>,
}

impl Help {
    fn open(source: &SharedSource, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let header = Header::read(source)?;
        let mut damaged = None;
        let files = read_directory(source, &header, &mut damaged, ctx)?;
        match &damaged {
            Some(error) if !options.lenient => return Err(error.clone()),
            _ => {}
        }
        let len = source.size().checked_sub(header.content);
        let len = len.ok_or_else(|| Error::truncated("the content of the help file is missing"))?;
        let content = source.slice(header.content, len)?;
        let packed = open_packed(&content, &files, ctx);
        if let Err(e) = &packed
            && e.is_fatal()
        {
            return Err(e.clone());
        }

        let is_shown = |file: &&File| match file.name.split_first() {
            Some((b'/', name)) => !matches!(name.first(), None | Some(b'#' | b'$')),
            Some(_) => !file.name.starts_with(b"::"),
            None => false,
        };
        let files: Vec<&File> = files.iter().filter(is_shown).collect();
        let decoder = NameDecoder::new(
            files.iter().map(|file| &file.name[..]),
            options.encoding,
            options.locale.as_deref(),
        );
        let entry = |(index, file): (usize, &&File)| entry(index, file, decoder);
        let is_legacy = files.iter().any(|file| !file.name.is_ascii())
            && decoder.code_page() != CodePage::UTF_8;
        Ok(Help {
            info: ArchiveInfo {
                format: FORMATS[0].id.to_owned(),
                solid: files.iter().any(|file| file.section != 0),
                damaged: damaged.is_some(),
                name_encoding: is_legacy.then(|| decoder.code_page().label()),
                ..ArchiveInfo::default()
            },
            entries: files.iter().enumerate().map(entry).collect(),
            places: files
                .iter()
                .map(|file| (file.section, file.offset))
                .collect(),
            content,
            packed,
        })
    }

    fn source(&self, section: u64) -> Result<&SharedSource> {
        match section {
            0 => Ok(&self.content),
            1 => Ok(&self.packed.as_ref().map_err(Clone::clone)?.source),
            _ => Err(Error::corrupt(
                "the file is in a section that does not exist",
            )),
        }
    }
}

fn entry(index: usize, file: &File, decoder: NameDecoder) -> Entry {
    let name = file.name.strip_prefix(b"/").unwrap_or(&file.name);
    let is_folder = name.ends_with(b"/") && file.len == 0;
    let is_utf8 = std::str::from_utf8(name).is_ok();
    Entry {
        index,
        path: decoder.decode(name).trim_end_matches('/').to_owned(),
        meta: Metadata {
            kind: match is_folder {
                true => EntryKind::Directory,
                false => EntryKind::File,
            },
            ..Metadata::default()
        },
        size: (!is_folder).then_some(file.len),
        packed_size: (!is_folder && file.section == 0).then_some(file.len),
        method: (!is_folder).then(|| {
            let method = if file.section == 0 { "Store" } else { "LZX" };
            method.to_owned()
        }),
        raw_path: (!is_utf8).then(|| name.to_vec()),
        ..Entry::default()
    }
}

/// Prepare the packed section for being read at any place.
fn open_packed(content: &SharedSource, files: &[File], ctx: &Ctx) -> Result<Packed> {
    let file = |name: &[u8]| {
        let is_wanted = |file: &&File| {
            file.section == 0 && file.name.strip_prefix(STORAGE).is_some_and(|n| n == name)
        };
        let file = files.iter().find(is_wanted);
        file.ok_or_else(|| Error::corrupt("the help file has no packed content"))
    };
    let find = |name: &[u8]| {
        let file = file(name)?;
        content.slice(file.offset, file.len)
    };
    let damaged = || Error::corrupt("the description of the packed content is damaged");

    let control = find(b"ControlData")?.read_vec_at(0, 20)?;
    let mut fields = Fields(&control[4..]);
    if fields.bytes(4) != Some(b"LZXC") {
        let message = "the content of the help file is packed with an unknown method";
        return Err(Error::unsupported_method(message));
    }
    let unit = match fields.u32() {
        Some(1) => 1,
        _ => FRAME_LEN,
    };
    let mut size = || fields.u32()?.checked_mul(unit).filter(|n| *n != 0);
    let interval = size().filter(|n| n.is_multiple_of(FRAME_LEN));
    let interval = interval.ok_or_else(damaged)?;
    let window = size().filter(|n| n.is_power_of_two()).ok_or_else(damaged)?;
    let memory = u64::from(interval) + lzx::Decoder::memory(window.ilog2());
    ctx.limits().check_decoder_memory(memory)?;

    let table = find(RESET_TABLE)?;
    let head = table.read_vec_at(0, 24)?;
    let mut fields = Fields(&head[4..]);
    let count = u64::from(fields.u32().unwrap_or(0));
    fields.u32();
    let start = fields.u32().unwrap_or(0);
    let size = fields.u64().unwrap_or(0);
    let table_len = (table.size().saturating_sub(start.into()) / 8).min(count) * 8;
    ctx.limits().check_decoder_memory(table_len)?;
    if table_len > MAX_TABLE_LEN {
        return Err(damaged());
    }
    let positions = table.read_vec_at(start.into(), table_len as usize)?;
    let positions = positions.as_chunks::<8>().0.iter();
    let positions: Vec<u64> = positions.map(|n| u64::from_le_bytes(*n)).collect();

    // If the end of the file is missing, whatever comes before it can still be unpacked.
    let packed = file(b"Content")?;
    let len = content.size().saturating_sub(packed.offset);
    let packed = content.slice(packed.offset, packed.len.min(len))?;
    let decode = move |index: usize| {
        let frames = (interval / FRAME_LEN) as usize;
        let first = index.checked_mul(frames);
        let begin = first.and_then(|first| positions.get(first)).copied();
        let begin =
            begin.ok_or_else(|| Error::corrupt("a part of the packed content is missing"))?;
        // The number of positions is that of the frames, or one more.
        let position = index as u64 * u64::from(interval);
        let left = size.saturating_sub(position).div_ceil(FRAME_LEN.into());
        let len = left.min(frames as u64) as usize * lzx::FRAME_LEN;
        let next = first
            .and_then(|first| positions.get(first + frames))
            .copied();
        if next.unwrap_or(begin) > packed.size() {
            return Err(Error::truncated("the help file ends too early"));
        }
        let end = next.unwrap_or(packed.size());
        // Even data that cannot be packed grows only by a few bytes.
        let packed_len = end
            .checked_sub(begin)
            .filter(|n| *n <= 2 * u64::from(interval));
        let packed_len = packed_len.ok_or_else(damaged)?;
        let input = packed.read_vec_at(begin, packed_len as usize)?;
        lzx::unpack_interval(window.ilog2(), &input, 0, len)
    };
    let blocks = Blocks::new(size, interval as usize, decode);
    Ok(Packed {
        source: Arc::new(blocks),
        interval: interval.into(),
    })
}

struct ChmReader(Arc<Help>);

impl ArchiveReader for ChmReader {
    fn info(&self) -> &ArchiveInfo {
        &self.0.info
    }

    fn entries(&self) -> &[Entry] {
        &self.0.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let help = &*self.0;
        let all = 0..help.entries.len();
        let mut wanted: Vec<usize> = all.filter(|&index| selection.contains(index)).collect();
        wanted.sort_by_key(|&index| help.places[index]);
        for index in wanted {
            ctx.check_cancelled()?;
            let entry = &help.entries[index];
            let (section, offset) = help.places[index];
            let len = entry.size.unwrap_or(0);
            let data = help.source(section).map(|source| {
                let data = source.cursor_at(offset, len);
                Box::new(VerifyingReader::new(data, Some(len), None)) as _
            });
            if deliver(sink, entry, data)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(ChmReader(Arc::clone(&self.0))))
    }

    /// Files that begin in the same interval should be unpacked by the same thread.
    fn block(&self, index: usize) -> usize {
        match (self.0.places[index], &self.0.packed) {
            ((1, offset), Ok(packed)) => {
                let interval = usize::try_from(offset / packed.interval).unwrap_or(usize::MAX);
                self.0.entries.len().saturating_add(interval)
            }
            _ => index,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_chunks() {
        assert_eq!(number(&mut Fields(&[0x81, 0x80, 0x03])), Some(0x4003));
        assert_eq!(number(&mut Fields(&[0xff; 12])), None);
        assert_eq!(number(&mut Fields(&[0x80])), None);

        let mut chunk = b"PMGL\x02\0\0\0............\x02/a\x01\x81\x00\x05".to_vec();
        chunk.extend([0xff, 0xff]);
        let mut files = Vec::new();
        read_chunk(&chunk, &mut files).unwrap();
        let [file] = &files[..] else { panic!() };
        assert_eq!((&file.name[..], file.section), (&b"/a"[..], 1));
        assert_eq!((file.offset, file.len), (128, 5));
        chunk[4] = 3;
        assert!(read_chunk(&chunk, &mut files).is_err());
        chunk[4] = 200;
        assert!(read_chunk(&chunk, &mut files).is_err());
        read_chunk(b"PMGI", &mut files).unwrap();
        assert_eq!(files.len(), 1);
    }
}
