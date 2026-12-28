//! Unpacking the data of folders.

use std::io::{self, Read};

use babydeer_codecs::{lzx, quantum};
use babydeer_core::{
    Ctx, Error, Result,
    reader::{Flow, VerifyingReader},
    source::{SharedSource, SourceExt},
    writer::spool,
};
use flate2::{Decompress, FlushDecompress};

use super::set::{File, Folder, Set};

/// Unpacked length of all records but the last one.
pub(super) const FRAME_LEN: usize = 32 << 10;

/// How a folder is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Store,
    MsZip,
    Quantum(u32),
    Lzx(u32),
    Unknown(u16),
}

impl Method {
    pub fn new(method: u16) -> Self {
        let window = u32::from(method >> 8 & 31);
        match method & 15 {
            0 => Method::Store,
            1 => Method::MsZip,
            2 => Method::Quantum(window),
            3 => Method::Lzx(window),
            _ => Method::Unknown(method),
        }
    }

    pub fn name(self) -> String {
        match self {
            Method::Store => "Store".to_owned(),
            Method::MsZip => "MSZIP".to_owned(),
            Method::Quantum(window) => format!("Quantum:{window}"),
            Method::Lzx(window) => format!("LZX:{window}"),
            Method::Unknown(method) => format!("Method {method}"),
        }
    }
}

enum Decoder {
    Store,
    MsZip(MsZip),
    Quantum(Box<quantum::Decoder>),
    Lzx {
        decoder: Box<lzx::Decoder>,
        /// What the last frame has left over.
        rest: Vec<u8>,
    },
}

impl Decoder {
    fn new(method: Method, ctx: &Ctx) -> Result<Self> {
        let limits = ctx.limits();
        Ok(match method {
            Method::Store => Decoder::Store,
            Method::MsZip => Decoder::MsZip(MsZip {
                inflate: Decompress::new(false),
                history: Vec::new(),
            }),
            Method::Quantum(window) => {
                limits.check_decoder_memory(quantum::Decoder::memory(window))?;
                Decoder::Quantum(Box::new(quantum::Decoder::new(window)?))
            }
            Method::Lzx(window) => {
                limits.check_decoder_memory(lzx::Decoder::memory(window))?;
                Decoder::Lzx {
                    decoder: Box::new(lzx::Decoder::new(window)?),
                    rest: Vec::new(),
                }
            }
            Method::Unknown(method) => {
                let message = format!("cabinets with the method {method} are not supported");
                return Err(Error::unsupported_method(message));
            }
        })
    }

    /// Unpack `packed` to the `len` bytes of a frame.
    fn unpack(&mut self, packed: &[u8], len: usize, frame: &mut Vec<u8>) -> Result<()> {
        frame.clear();
        match self {
            Decoder::Store if packed.len() != len => {
                return Err(Error::corrupt("a record of the cabinet has a wrong size"));
            }
            Decoder::Store => frame.extend_from_slice(packed),
            Decoder::MsZip(decoder) => decoder.unpack(packed, len, frame)?,
            Decoder::Quantum(decoder) => frame.extend_from_slice(decoder.frame(packed, len)?),
            Decoder::Lzx { decoder, rest } => {
                let joined;
                let input = match rest.is_empty() {
                    true => packed,
                    false => {
                        joined = [&rest[..], packed].concat();
                        &joined[..]
                    }
                };
                let (data, used) = decoder.frame(input, len)?;
                frame.extend_from_slice(data);
                *rest = input[used..].to_vec();
                if rest.len() > 1 {
                    rest.clear();
                }
            }
        }
        Ok(())
    }
}

struct MsZip {
    inflate: Decompress,
    /// The last frames, which this one can refer to.
    history: Vec<u8>,
}

impl MsZip {
    fn unpack(&mut self, packed: &[u8], len: usize, frame: &mut Vec<u8>) -> Result<()> {
        let damaged = || Error::corrupt("the MSZIP data is damaged");
        let packed = packed.strip_prefix(b"CK").ok_or_else(damaged)?;
        self.inflate.reset(false);
        if !self.history.is_empty() {
            let result = self.inflate.set_dictionary(&self.history);
            result.map_err(|_| damaged())?;
        }
        frame.resize(len, 0);
        let result = self
            .inflate
            .decompress(packed, frame, FlushDecompress::Finish);
        result.map_err(|_| damaged())?;
        if self.inflate.total_out() != len as u64 {
            return Err(Error::corrupt("a record of the cabinet has a wrong size"));
        }
        let kept = (FRAME_LEN - len).min(self.history.len());
        self.history.drain(..self.history.len() - kept);
        self.history.extend_from_slice(frame);
        Ok(())
    }
}

/// The checksum of a record, whose parts are added one after the other.
pub(super) fn checksum(data: &[u8], seed: u32) -> u32 {
    let (words, rest) = data.as_chunks::<4>();
    let sum = words
        .iter()
        .fold(seed, |sum, word| sum ^ u32::from_le_bytes(*word));
    sum ^ rest.iter().fold(0, |n, &byte| n << 8 | u32::from(byte))
}

/// The unpacked data of a folder.
struct FolderReader<'a> {
    source: &'a SharedSource,
    folder: &'a Folder,
    method: Method,
    decoder: Decoder,
    ctx: &'a Ctx,
    part: usize,
    /// Where the next record is, and how many follow in this part.
    at: u64,
    records: u16,
    frame: Vec<u8>,
    /// Where the frame ends in the folder.
    end: u64,
    /// How much of the frame is left.
    left: usize,
    failed: Option<Error>,
}

/// What the head of a record says.
struct Record {
    data_at: u64,
    len: usize,
    unpacked_len: usize,
    sum: u32,
    head: Vec<u8>,
}

impl<'a> FolderReader<'a> {
    fn new(source: &'a SharedSource, folder: &'a Folder, ctx: &'a Ctx) -> Result<Self> {
        if let Some(error) = &folder.no_start {
            return Err(error.clone());
        }
        let method = Method::new(folder.method);
        let mut reader = FolderReader {
            source,
            folder,
            method,
            decoder: Decoder::new(method, ctx)?,
            ctx,
            part: 0,
            at: 0,
            records: 0,
            frame: Vec::new(),
            end: 0,
            left: 0,
            failed: None,
        };
        if let Some(part) = folder.parts.first() {
            (reader.at, reader.records) = (part.at, part.records);
        }
        Ok(reader)
    }

    fn next_record(&mut self) -> Result<Option<Record>> {
        while self.records == 0 {
            self.part += 1;
            let Some(part) = self.folder.parts.get(self.part) else {
                return Ok(None);
            };
            (self.at, self.records) = (part.at, part.records);
        }
        let reserve = self
            .folder
            .parts
            .get(self.part)
            .map_or(0, |part| part.reserve);
        let head_len = 8 + usize::from(reserve);
        let head = self.source.read_vec_at(self.at, head_len)?;
        let Some(&[a, b, c, d, low, high, unpacked_low, unpacked_high]) = head.first_chunk() else {
            return Err(Error::truncated("the cabinet ends too early"));
        };
        let record = Record {
            data_at: self.at + head_len as u64,
            len: u16::from_le_bytes([low, high]).into(),
            unpacked_len: u16::from_le_bytes([unpacked_low, unpacked_high]).into(),
            sum: u32::from_le_bytes([a, b, c, d]),
            head,
        };
        self.records -= 1;
        self.at = record.data_at + record.len as u64;
        Ok(Some(record))
    }

    fn data(&self, record: &Record) -> Result<Vec<u8>> {
        let data = self.source.read_vec_at(record.data_at, record.len)?;
        let sum = checksum(record.head.get(4..).unwrap_or_default(), checksum(&data, 0));
        if record.sum != 0 && record.sum != sum {
            return Err(Error::checksum("the checksum of the packed data is wrong"));
        }
        Ok(data)
    }

    /// Unpack the next frame, or only find out its size if it ends before `wanted` and nothing
    /// after it depends on it. Returns `false` at the end of the folder.
    fn next_frame(&mut self, wanted: u64) -> Result<bool> {
        self.ctx.check_cancelled()?;
        self.left = 0;
        self.frame.clear();
        let Some(mut record) = self.next_record()? else {
            return Ok(false);
        };
        let end = |record: &Record| self.end + record.unpacked_len as u64;
        if self.method == Method::Store && record.unpacked_len > 0 && end(&record) <= wanted {
            self.end = end(&record);
            return Ok(true);
        }
        // Files after a damaged record of stored data have to be found nevertheless.
        self.end += record.unpacked_len as u64;
        let mut data = self.data(&record)?;
        while record.unpacked_len == 0 && !data.is_empty() {
            // Only the last record of a cabinet can go on in the next one.
            if self.records > 0 {
                break;
            }
            let Some(next) = self.next_record()? else {
                return Ok(false);
            };
            self.end += next.unpacked_len as u64;
            data.extend(self.data(&next)?);
            record = next;
        }
        let len = record.unpacked_len;
        if len > FRAME_LEN {
            return Err(Error::corrupt("a record of the cabinet is too large"));
        }
        self.decoder.unpack(&data, len, &mut self.frame)?;
        self.left = len;
        Ok(true)
    }

    /// Unpack more. What comes after an error is not reliable.
    fn advance(&mut self, wanted: u64) -> Result<()> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let result = self.next_frame(wanted).and_then(|is_there| {
            let no_end = || match &self.folder.no_end {
                Some(error) => error.clone(),
                None => Error::truncated("a folder of the cabinet is shorter than its files"),
            };
            is_there.then_some(()).ok_or_else(no_end)
        });
        result.inspect_err(|e| self.failed = Some(e.clone()))
    }

    fn skip_to(&mut self, wanted: u64) -> Result<()> {
        // A damaged record of stored data does not matter for files behind it.
        if self.method == Method::Store && self.end <= wanted {
            self.failed = None;
        }
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        while self.end <= wanted {
            self.advance(wanted)?;
        }
        self.left = (self.end - wanted) as usize;
        Ok(())
    }

    /// The next `len` bytes.
    fn take(&mut self, len: u64) -> Range<'_, 'a> {
        Range {
            folder: self,
            left: len,
        }
    }
}

struct Range<'r, 'a> {
    folder: &'r mut FolderReader<'a>,
    left: u64,
}

impl Read for Range<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        while self.folder.left == 0 {
            self.folder.advance(0)?;
        }
        let folder = &mut *self.folder;
        let data = &folder.frame[folder.frame.len() - folder.left..];
        let wanted = usize::try_from(self.left).unwrap_or(usize::MAX);
        let len = data.len().min(buf.len()).min(wanted);
        buf[..len].copy_from_slice(&data[..len]);
        folder.left -= len;
        self.left -= len as u64;
        Ok(len)
    }
}

/// Gets the data of a file, given by its number.
pub(crate) type FileSink<'s> = dyn FnMut(usize, Result<Box<dyn Read + '_>>) -> Result<Flow> + 's;

impl Set {
    /// Unpack files, given by their numbers, in the order in which they are stored.
    pub fn read_files(
        &self,
        mut wanted: Vec<usize>,
        ctx: &Ctx,
        sink: &mut FileSink<'_>,
    ) -> Result<()> {
        let key = |&index: &usize| {
            let file = self.files.get(index);
            file.map(|file| (file.folder, file.offset, file.size))
        };
        wanted.retain(|index| *index < self.files.len());
        wanted.sort_by_key(key);
        for files in wanted.chunk_by(|a, b| key(a).map(|k| k.0) == key(b).map(|k| k.0)) {
            if self.read_folder(files, ctx, sink)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    /// Unpack files of the same folder, sorted by their position.
    fn read_folder(&self, indices: &[usize], ctx: &Ctx, sink: &mut FileSink<'_>) -> Result<Flow> {
        let Some(folder) = indices
            .first()
            .and_then(|&i| self.folders.get(self.files[i].folder))
        else {
            return Err(Error::internal("a folder of the cabinet does not exist"));
        };
        let end = |file: &File| file.offset + file.size;
        let mut reader = FolderReader::new(&self.source.0, folder, ctx);
        let mut rest = indices;
        while let Some((&first, others)) = rest.split_first() {
            ctx.check_cancelled()?;
            let file = &self.files[first];
            if file.size == 0 {
                rest = others;
                if sink(first, Ok(Box::new(io::empty())))? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
                continue;
            }
            // Several files can share the same data, in full or in part.
            let mut last = end(file);
            let together = others.iter().take_while(|&&index| {
                let other = &self.files[index];
                let is_shared = other.offset < last;
                last = last.max(end(other));
                is_shared
            });
            let count = 1 + together.count();
            let last = rest[..count].iter().map(|&i| end(&self.files[i])).max();
            let len = last.unwrap_or(0) - file.offset;
            let group;
            (group, rest) = rest.split_at(count);

            let ready = match &mut reader {
                Ok(reader) => reader.skip_to(file.offset).map(|()| reader),
                Err(e) => Err(e.clone()),
            };
            let reader = match ready {
                Ok(reader) => reader,
                Err(e) => {
                    for &index in group {
                        if sink(index, Err(e.clone()))? == Flow::Stop {
                            return Ok(Flow::Stop);
                        }
                    }
                    continue;
                }
            };
            if count == 1 {
                let data = VerifyingReader::new(reader.take(len), Some(len), None);
                if sink(first, Ok(Box::new(data)))? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
                continue;
            }
            let shared = spool(&mut reader.take(len), ctx);
            for &index in group {
                let other = &self.files[index];
                let data = shared.as_ref().map_err(Clone::clone).map(|shared| {
                    let data = shared.cursor_at(other.offset - file.offset, other.size);
                    Box::new(VerifyingReader::new(data, Some(other.size), None)) as Box<dyn Read>
                });
                if sink(index, data)? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
        }
        Ok(Flow::Continue)
    }

    /// The method of a file as people call it.
    pub fn method(&self, file: &File) -> String {
        let folder = self.folders.get(file.folder);
        folder.map_or_else(String::new, |folder| Method::new(folder.method).name())
    }

    /// Whether the data is stored as it is.
    pub fn is_stored(&self, file: &File) -> bool {
        let folder = self.folders.get(file.folder);
        folder.is_some_and(|folder| Method::new(folder.method) == Method::Store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_of_the_specification() {
        // The example cabinet, whose data begins with a line of a C program.
        assert_eq!(checksum(&[], 7), 7);
        assert_eq!(checksum(&[1, 0, 0, 0, 1, 2, 3], 0), 0x01_0203 ^ 1);
        assert_eq!(checksum(&[1, 2], 0), 0x0102);
        assert_eq!(checksum(&[9], 0), 9);
    }
}
