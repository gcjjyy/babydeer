//! XAR, the archives in which macOS installs software: `.pkg` and `.xip` files.
//!
//! The facts are from the source of [xar](https://github.com/apple-oss-distributions/xar)
//! and from packages of Apple and others.
//!
//! # Layout
//!
//! ```text
//! 0 "xar!"   4 u16 length of this header   6 u16 version (1)   8 u64 packed length and
//! 16 u64 length of the table of contents   24 u32 kind of its checksum
//! ```
//!
//! Numbers are big-endian. The table of contents follows the header. It is an XML document,
//! packed with zlib. Behind it is the *heap*, in which everything else is. Positions in the
//! table are relative to its beginning.
//!
//! ```text
//! <xar><toc>
//!   <checksum style="sha1"><offset>0</offset><size>20</size></checksum>
//!   <file id="1"><name>folder</name><type>directory</type><mode>0755</mode>
//!     <file id="2"><name>text</name><type>file</type><mtime>2024-12-03T19:22:25Z</mtime>
//!       <data>
//!         <offset>20</offset> <length>packed</length> <size>unpacked</size>
//!         <encoding style="application/x-gzip"/>
//!         <archived-checksum style="sha1">...</archived-checksum>
//!         <extracted-checksum style="sha1">...</extracted-checksum>
//!       </data></file></file>
//!   <file id="3"><name enctype="base64">...</name><type>symlink</type><link>target</link></file>
//!   <file id="4"><name>again</name><type link="2">hardlink</type></file>
//! </toc></xar>
//! ```
//!
//! The first checksum is that of the packed table. What is called gzip is zlib data. Of
//! files with several names the one with the type link `original` has the data.
//!
//! The files of a package are in `Payload` and its scripts in `Scripts`, those of a `.xip`
//! file in `Content`. These are archives of the kind cpio, compressed with gzip or packed
//! as [`pbzx`](babydeer_codecs::pbzx).

mod digest;
mod toc;

use std::{
    io::{self, Read},
    sync::Arc,
};

use babydeer_codecs::{bzip2, xz};
use babydeer_core::{
    Ctx, Entry, Error, Result,
    entry::ArchiveInfo,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
};
use flate2::read::{MultiGzDecoder, ZlibDecoder};
use lzma_rust2::LzmaReader;

use self::{
    digest::{Digest, DigestReader},
    toc::{Data, Encoding},
};

const MAGIC: &[u8] = b"xar!";
const HEADER_LEN: usize = 28;
const MAX_TOC_LEN: u64 = 256 << 20;

#[derive(Debug)]
pub(crate) struct Xar;

static FORMATS: [FormatInfo; 2] = [
    FormatInfo {
        id: "pkg",
        name: "PKG",
        extensions: &["pkg", "mpkg", "xip"],
        mime_types: &["application/vnd.apple.installer+xml"],
        write: None,
    },
    FormatInfo {
        id: "xar",
        name: "XAR",
        extensions: &["xar", "safariextz"],
        mime_types: &["application/x-xar"],
        write: None,
    },
];

const PKG: &FormatInfo = &FORMATS[0];
const XAR: &FormatInfo = &FORMATS[1];

impl FormatHandler for Xar {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let format = match probe.has_extension(PKG.extensions) {
            true => PKG,
            false => XAR,
        };
        let header = Header::new(probe.head)?;
        let is_valid = header.version == 1 && header.toc_at >= HEADER_LEN as u64;
        let confidence = match is_valid {
            true => Confidence::CERTAIN,
            false => Confidence::STRONG,
        };
        Some((format, confidence))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        Ok(Box::new(XarReader::new(
            format,
            &input.source,
            options,
            ctx,
        )?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[]
    }
}

struct Header {
    version: u16,
    toc_at: u64,
    packed_len: u64,
    toc_len: u64,
}

impl Header {
    fn new(head: &[u8]) -> Option<Self> {
        let head = head.first_chunk::<HEADER_LEN>()?;
        let [_, _, _, _, a, b, c, d, rest @ ..] = head;
        let (packed_len, rest) = rest.split_first_chunk()?;
        head.starts_with(MAGIC).then_some(Header {
            toc_at: u16::from_be_bytes([*a, *b]).into(),
            version: u16::from_be_bytes([*c, *d]),
            packed_len: u64::from_be_bytes(*packed_len),
            toc_len: u64::from_be_bytes(*rest.first_chunk()?),
        })
    }
}

#[derive(Clone)]
struct XarReader {
    heap: SharedSource,
    info: ArchiveInfo,
    entries: Arc<[Entry]>,
    /// Where the data of each entry is.
    data: Arc<[Option<Data>]>,
}

impl XarReader {
    fn new(
        format: &FormatInfo,
        file: &SharedSource,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Self> {
        let head = file.read_up_to_at(0, HEADER_LEN)?;
        let header = Header::new(&head);
        let header = header.ok_or_else(|| Error::unsupported_format("not a XAR archive"))?;
        if header.version != 1 {
            let error = format!("version {} of XAR archives", header.version);
            return Err(Error::unsupported_format(error));
        }
        if header.toc_len > MAX_TOC_LEN || header.packed_len > MAX_TOC_LEN {
            return Err(Error::corrupt("the table of contents is impossibly large"));
        }
        let limits = ctx.limits();
        limits.check_decoder_memory(header.toc_len + header.packed_len)?;
        let packed = file.read_vec_at(header.toc_at, header.packed_len as usize)?;
        let mut damaged = false;
        let mut text = Vec::new();
        let unpacked = ZlibDecoder::new(&packed[..])
            .take(header.toc_len + 1)
            .read_to_end(&mut text);
        let unpacked = match unpacked {
            Ok(_) if text.len() as u64 != header.toc_len => {
                Err(Error::corrupt("the table of contents has the wrong length"))
            }
            Ok(_) => Ok(()),
            Err(e) => Err(Error::corrupt("the table of contents is damaged").with_source(e)),
        };
        let mut damage = |result: Result<()>| match result {
            Err(error) if !options.lenient || error.is_fatal() => Err(error),
            Err(_) => {
                damaged = true;
                Ok(())
            }
            Ok(()) => Ok(()),
        };
        damage(unpacked)?;

        let text = String::from_utf8_lossy(&text);
        let mut toc = toc::Toc::default();
        damage(toc.read(&text, ctx))?;
        let heap_at = header.toc_at + header.packed_len;
        let heap = file.slice(heap_at, file.size().saturating_sub(heap_at))?;
        if let Some((digest, at, len)) = toc.checksum.take() {
            let verified = heap
                .read_vec_at(at, len.min(64) as usize)
                .and_then(|expected| {
                    let mut found = digest;
                    found.update(&packed);
                    match found.finish() == expected {
                        true => Ok(()),
                        false => Err(Error::checksum(
                            "the checksum of the table of contents is wrong",
                        )),
                    }
                });
            damage(verified)?;
        }
        let (entries, data) = toc.finish(ctx)?;
        Ok(XarReader {
            heap,
            info: ArchiveInfo {
                format: format.id.to_owned(),
                damaged,
                ..ArchiveInfo::default()
            },
            entries: entries.into(),
            data: data.into(),
        })
    }

    fn open(&self, entry: &Entry, ctx: &Ctx) -> Result<Box<dyn Read>> {
        let Some(data) = &self.data[entry.index] else {
            return Ok(Box::new(io::empty()));
        };
        let packed = self.heap.slice(data.at, data.len);
        let packed = packed.map_err(|_| Error::truncated("the data of the file is missing"))?;
        if let Some(expected) = &data.packed_digest {
            // Decoders do not always read to the very end, so this cannot be done on the way.
            // Uncompressed files need it only once.
            if data.encoding != Encoding::Stored || data.digest.is_none() {
                let mut whole = expected.verify(packed.cursor());
                let mut buffer = vec![0; 256 << 10];
                while whole.read(&mut buffer)? > 0 {
                    ctx.check_cancelled()?;
                }
            }
        }
        let limits = ctx.limits();
        let first = packed.read_up_to_at(0, 6)?;
        let decoder: Box<dyn Read> = match &data.encoding {
            Encoding::Stored => Box::new(packed.cursor()),
            Encoding::Gzip if first.starts_with(b"\x1f\x8b") => {
                Box::new(MultiGzDecoder::new(packed.cursor()))
            }
            Encoding::Gzip => Box::new(ZlibDecoder::new(packed.cursor())),
            Encoding::Bzip2 => Box::new(bzip2::Decoder::new(packed.cursor(), ctx.threads())),
            Encoding::Lzma if first == xz::MAGIC => {
                let index = xz::Index::read(&packed);
                Box::new(xz::Decoder::new(packed, index, ctx.threads(), limits))
            }
            Encoding::Lzma => {
                let header = packed.read_vec_at(0, 13)?;
                let dictionary = header.get(1..5).and_then(|size| size.first_chunk());
                let dictionary = dictionary.map_or(0, |size| u32::from_le_bytes(*size));
                limits.check_decoder_memory(dictionary.into())?;
                let reader = LzmaReader::new_mem_limit(packed.cursor(), u32::MAX, None);
                Box::new(
                    reader
                        .map_err(|e| Error::corrupt("the LZMA data is damaged").with_source(e))?,
                )
            }
            Encoding::Unknown(name) => {
                return Err(Error::unsupported_method(format!("the encoding {name}")));
            }
            Encoding::Missing => {
                let error = "the file that this hard link refers to is missing";
                return Err(Error::corrupt(error));
            }
        };
        let decoder: Box<dyn Read> = match &data.digest {
            Some(expected) => Box::new(expected.verify(decoder)),
            None => decoder,
        };
        Ok(Box::new(VerifyingReader::new(decoder, entry.size, None)))
    }
}

impl ArchiveReader for XarReader {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let selected = self.entries.iter();
        let mut selected: Vec<&Entry> = selected
            .filter(|entry| selection.contains(entry.index))
            .collect();
        selected.sort_by_key(|entry| self.data[entry.index].as_ref().map_or(0, |data| data.at));
        for entry in selected {
            ctx.check_cancelled()?;
            if deliver(sink, entry, self.open(entry, ctx))? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(self.clone()))
    }
}

/// The checksum of what passes through has to be this one.
#[derive(Clone, Debug)]
struct Expected {
    digest: Digest,
    value: Vec<u8>,
}

impl Expected {
    fn verify<R: Read>(&self, data: R) -> DigestReader<R> {
        DigestReader::new(data, self.digest.clone(), self.value.clone())
    }
}
