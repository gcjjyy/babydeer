//! All formats of this crate. One handler takes care of them, because what is in a compressed
//! file has to be found out only once.

use babydeer_core::{
    Ctx, Error, Result,
    format::{
        Confidence, ExtraInfo, FormatHandler, FormatInfo, Input, MethodInfo, OpenOptions, Probe,
        WriteCaps,
    },
    output::Output,
    reader::ArchiveReader,
    writer::{ArchiveWriter, CreateOptions},
};

use crate::{
    ar::{self, ArReader},
    codec::{Codec, Encode, Encoding},
    cpio,
    deb::{self, DebReader},
    rpm::{self, RpmReader},
    sequence,
    single::{SingleReader, SingleWriter},
    tar::{self, TarOptions, TarReader, TarWriter},
};

const PRECISE_TIMES: ExtraInfo = ExtraInfo {
    key: "precise-times",
    values: "yes",
    description: "yes to store fractions of a second",
};
const DICTIONARY: ExtraInfo = ExtraInfo {
    key: "dictionary",
    values: "4k-512m",
    description: "size of the dictionary, from 4K to 512M",
};
const XZ_DICTIONARY: ExtraInfo = ExtraInfo {
    key: DICTIONARY.key,
    values: "64k-768m",
    description: "size of the dictionary, from 64K to 768M",
};

const DEFLATE: MethodInfo = method("deflate", "Deflate");
const BZIP2: MethodInfo = method("bzip2", "BZip2");
const XZ: MethodInfo = method("xz", "LZMA2");
const ZSTD: MethodInfo = method("zstd", "Zstandard");
const LZMA: MethodInfo = method("lzma", "LZMA");
const BROTLI: MethodInfo = method("brotli", "Brotli");
const LZ4: MethodInfo = MethodInfo {
    levels: false,
    ..method("lz4", "LZ4")
};
const LZW: MethodInfo = MethodInfo {
    levels: false,
    ..method("lzw", "LZW")
};

const fn method(id: &'static str, name: &'static str) -> MethodInfo {
    MethodInfo {
        id,
        name,
        levels: true,
    }
}

const fn tar(
    id: &'static str,
    name: &'static str,
    extensions: &'static [&'static str],
    mime_types: &'static [&'static str],
    methods: &'static [MethodInfo],
    extra: &'static [ExtraInfo],
) -> FormatInfo {
    FormatInfo {
        id,
        name,
        extensions,
        mime_types,
        write: Some(WriteCaps {
            methods,
            volumes: true,
            comment: true,
            symlinks: true,
            hardlinks: true,
            edit: true,
            extra,
            ..WriteCaps::NONE
        }),
    }
}

const fn single(
    id: &'static str,
    name: &'static str,
    extensions: &'static [&'static str],
    mime_types: &'static [&'static str],
    methods: &'static [MethodInfo],
    extra: &'static [ExtraInfo],
) -> FormatInfo {
    FormatInfo {
        id,
        name,
        extensions,
        mime_types,
        write: Some(WriteCaps {
            methods,
            volumes: true,
            multiple_entries: false,
            extra,
            ..WriteCaps::NONE
        }),
    }
}

const fn read_only(
    id: &'static str,
    name: &'static str,
    extensions: &'static [&'static str],
    mime_types: &'static [&'static str],
) -> FormatInfo {
    FormatInfo {
        id,
        name,
        extensions,
        mime_types,
        write: None,
    }
}

/// `tar.` in front of the name of a format for single files gives that for archives.
static FORMATS: &[FormatInfo] = &[
    read_only("ar", "AR", &["a", "ar", "lib"], &["application/x-archive"]),
    read_only(
        "cpio",
        "CPIO",
        &[
            "cpio",
            "cpgz",
            "cpio.gz",
            "cpio.bz2",
            "cpio.xz",
            "cpio.zst",
            "cpio.lz4",
            "cpio.lzma",
        ],
        &["application/x-cpio", "application/x-cpio-compressed"],
    ),
    read_only(
        "deb",
        "DEB",
        &["deb", "udeb", "ddeb", "ipk"],
        &["application/vnd.debian.binary-package"],
    ),
    read_only(
        "rpm",
        "RPM",
        &["rpm"],
        &["application/x-rpm", "application/x-source-rpm"],
    ),
    tar(
        "tar",
        "TAR",
        &["tar", "ova", "gem", "cbt"],
        &["application/x-tar"],
        &[],
        &[PRECISE_TIMES],
    ),
    tar(
        "tar.gz",
        "TAR.GZ",
        &["tar.gz", "tgz", "taz", "crate"],
        &["application/x-compressed-tar"],
        &[DEFLATE],
        &[PRECISE_TIMES],
    ),
    tar(
        "tar.xz",
        "TAR.XZ",
        &["tar.xz", "txz"],
        &["application/x-xz-compressed-tar"],
        &[XZ],
        &[PRECISE_TIMES, XZ_DICTIONARY],
    ),
    tar(
        "tar.zst",
        "TAR.ZST",
        &["tar.zst", "tzst"],
        &["application/x-zstd-compressed-tar"],
        &[ZSTD],
        &[PRECISE_TIMES],
    ),
    tar(
        "tar.bz2",
        "TAR.BZ2",
        &["tar.bz2", "tbz2", "tbz", "tb2", "tz2"],
        &[
            "application/x-bzip2-compressed-tar",
            "application/x-bzip-compressed-tar",
        ],
        &[BZIP2],
        &[PRECISE_TIMES],
    ),
    tar(
        "tar.lz4",
        "TAR.LZ4",
        &["tar.lz4", "tlz4"],
        &["application/x-lz4-compressed-tar"],
        &[LZ4],
        &[PRECISE_TIMES],
    ),
    tar(
        "tar.lz",
        "TAR.LZ",
        &["tar.lz"],
        &["application/x-lzip-compressed-tar"],
        &[LZMA],
        &[PRECISE_TIMES, DICTIONARY],
    ),
    tar(
        "tar.lzma",
        "TAR.LZMA",
        &["tar.lzma", "tlz"],
        &["application/x-lzma-compressed-tar"],
        &[LZMA],
        &[PRECISE_TIMES, DICTIONARY],
    ),
    tar(
        "tar.br",
        "TAR.BR",
        &["tar.br", "tbr"],
        &["application/x-brotli-compressed-tar"],
        &[BROTLI],
        &[PRECISE_TIMES],
    ),
    tar(
        "tar.z",
        "TAR.Z",
        &["tar.z"],
        &["application/x-tarz"],
        &[LZW],
        &[PRECISE_TIMES],
    ),
    single(
        "gz",
        "GZ",
        &["gz"],
        &["application/gzip", "application/x-gzip"],
        &[DEFLATE],
        &[],
    ),
    single(
        "xz",
        "XZ",
        &["xz"],
        &["application/x-xz"],
        &[XZ],
        &[XZ_DICTIONARY],
    ),
    single(
        "zst",
        "ZST",
        &["zst"],
        &["application/zstd", "application/x-zstd"],
        &[ZSTD],
        &[],
    ),
    single(
        "bz2",
        "BZ2",
        &["bz2", "bz"],
        &["application/x-bzip2", "application/x-bzip"],
        &[BZIP2],
        &[],
    ),
    single("lz4", "LZ4", &["lz4"], &["application/x-lz4"], &[LZ4], &[]),
    single(
        "lz",
        "LZ",
        &["lz"],
        &["application/x-lzip"],
        &[LZMA],
        &[DICTIONARY],
    ),
    single(
        "lzma",
        "LZMA",
        &["lzma"],
        &["application/x-lzma"],
        &[LZMA],
        &[DICTIONARY],
    ),
    single(
        "br",
        "BR",
        &["br"],
        &["application/x-brotli"],
        &[BROTLI],
        &[],
    ),
    single("z", "Z", &["z"], &["application/x-compress"], &[LZW], &[]),
    // The files in packages for the Mac.
    read_only("pbzx", "PBZX", &["pbzx"], &[]),
];

/// The part of the names of formats that stands for the compression.
fn suffix_of(codec: Codec) -> &'static str {
    match codec {
        Codec::Gzip => "gz",
        Codec::Bzip2 => "bz2",
        Codec::Xz => "xz",
        Codec::Zstd => "zst",
        Codec::Lz4 => "lz4",
        Codec::Lzip => "lz",
        Codec::Lzma => "lzma",
        Codec::Brotli => "br",
        Codec::Compress => "z",
        Codec::Pbzx => "pbzx",
    }
}

fn codec_of(id: &str) -> Option<Codec> {
    let suffix = id.strip_prefix("tar.").unwrap_or(id);
    let mut all = Codec::ALL.into_iter().chain([Codec::Pbzx]);
    all.find(|codec| suffix_of(*codec) == suffix)
}

fn format_of(id: &str) -> Option<&'static FormatInfo> {
    FORMATS.iter().find(|format| format.id == id)
}

/// The format for tar archives or single files.
fn stream_format(is_tar: bool, codec: Option<Codec>) -> Option<&'static FormatInfo> {
    match codec.map(suffix_of) {
        None => format_of("tar"),
        Some(suffix) if is_tar => format_of(&format!("tar.{suffix}")),
        Some(suffix) => format_of(suffix),
    }
}

fn is_tar(format: &FormatInfo) -> bool {
    format.id.starts_with("tar")
}

/// What a file is that begins with `head`, which may have been compressed.
fn archive_of(head: &[u8]) -> Option<(&'static FormatInfo, Confidence)> {
    let (id, confidence) = if deb::is_header(head) {
        ("deb", Confidence::CERTAIN)
    } else if tar::is_header(head) {
        // Without this mark there is only the checksum to go by.
        let is_marked = head
            .get(257..)
            .is_some_and(|rest| rest.starts_with(b"ustar"));
        let confidence = match is_marked {
            true => Confidence::CERTAIN,
            false => Confidence::STRONG,
        };
        ("tar", confidence)
    } else if cpio::is_header(head) {
        let confidence = match head.starts_with(b"0") {
            true => Confidence::CERTAIN,
            false => Confidence::STRONG,
        };
        ("cpio", confidence)
    } else {
        return None;
    };
    Some((format_of(id)?, confidence))
}

/// Handles everything.
#[derive(Debug)]
pub(crate) struct Unix;

impl FormatHandler for Unix {
    fn formats(&self) -> &'static [FormatInfo] {
        FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        if let Some(found) = archive_of(probe.head) {
            return Some(found);
        }
        if probe.starts_with(ar::MAGIC) || probe.starts_with(ar::THIN_MAGIC) {
            return Some((format_of("ar")?, Confidence::CERTAIN));
        }
        if probe.starts_with(rpm::MAGIC) {
            return Some((format_of("rpm")?, Confidence::CERTAIN));
        }
        let is_named = |codec| {
            let formats = [
                stream_format(true, Some(codec)),
                stream_format(false, Some(codec)),
            ];
            let mut formats = formats.into_iter().flatten();
            formats.any(|format| probe.has_extension(format.extensions))
        };
        // Nothing but the name tells that something is packed with Brotli.
        let codec = is_named(Codec::Brotli).then_some(Codec::Brotli);
        if let Some(codec) = Codec::detect(probe.head).or(codec) {
            let single = stream_format(false, Some(codec))?;
            let tar = stream_format(true, Some(codec)).unwrap_or(single);
            let start = codec.peek(probe.source, 512);
            let archive = start.as_deref().and_then(archive_of);
            if let Some((format, _)) = archive {
                let format = if format.id == "tar" { tar } else { format };
                return Some((format, Confidence::CERTAIN));
            }
            // An archive without entries consists of zeros.
            let is_empty = start
                .as_ref()
                .is_none_or(|start| start.iter().all(|byte| *byte == 0));
            if is_empty && probe.has_extension(tar.extensions) {
                let confidence = match start {
                    Some(_) => Confidence::CERTAIN,
                    None => Confidence::STRONG,
                };
                return Some((tar, confidence));
            }
            let confidence = match codec {
                Codec::Brotli => Confidence::NAME_ONLY,
                Codec::Lzma if !is_named(codec) => {
                    // What cannot be unpacked is something else.
                    start?;
                    Confidence::WEAK
                }
                _ => Confidence::STRONG,
            };
            return Some((single, confidence));
        }
        let is_empty = !probe.head.is_empty() && probe.head.iter().all(|byte| *byte == 0);
        let tar = format_of("tar")?;
        (is_empty && probe.has_extension(tar.extensions)).then_some((tar, Confidence::WEAK))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let codec = codec_of(format.id);
        Ok(match format.id {
            "ar" => {
                let input = sequence::Input::Plain(input.source);
                Box::new(ArReader::new("ar", input, options, ctx)?)
            }
            "cpio" => Box::new(cpio::open(input.source, options, ctx)?),
            "deb" => Box::new(DebReader::new(input.source, options, ctx)?),
            "rpm" => Box::new(RpmReader::new(input.source, options, ctx)?),
            id if is_tar(format) => {
                let input = sequence::Input::new(input.source, codec, options, ctx);
                Box::new(TarReader::new(id, input, options, ctx)?)
            }
            id => {
                let codec = codec.ok_or_else(|| Error::internal("unknown format"))?;
                let extensions = format.extensions;
                Box::new(SingleReader::new(
                    id, extensions, input, codec, options, ctx,
                )?)
            }
        })
    }

    fn create(
        &self,
        format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        let extra = |info: ExtraInfo| options.extra.get(info.key).map(String::as_str);
        let dictionary = extra(DICTIONARY).map(dictionary_size).transpose()?;
        let codec = codec_of(format.id);
        if !is_tar(format) {
            let codec = codec.ok_or_else(|| Error::internal("unknown format"))?;
            return Ok(Box::new(SingleWriter::new(
                codec, output, options, dictionary,
            )));
        }
        let settings = TarOptions {
            precise_times: extra(PRECISE_TIMES)
                .map(is_yes)
                .transpose()?
                .unwrap_or(false),
            comment: options.comment.clone(),
        };
        let encoding = Encoding {
            level: options.level,
            dictionary,
            ..Encoding::default()
        };
        let output: Box<dyn Encode> = match codec {
            Some(codec) => codec.encoder(output, &encoding, ctx)?,
            None => Box::new(output),
        };
        Ok(Box::new(TarWriter::new(output, &settings)?))
    }
}

fn is_yes(text: &str) -> Result<bool> {
    match text.to_ascii_lowercase().as_str() {
        "yes" | "true" | "on" | "1" => Ok(true),
        "no" | "false" | "off" | "0" => Ok(false),
        _ => Err(Error::invalid_argument(format!(
            "{text:?} is neither yes nor no"
        ))),
    }
}

/// Read a size like `64M`. The encoders know what they can do with it.
fn dictionary_size(text: &str) -> Result<u32> {
    let lower = text.trim().to_ascii_lowercase();
    let lower = lower
        .strip_suffix("ib")
        .or(lower.strip_suffix('b'))
        .unwrap_or(&lower);
    let (digits, shift) = match lower.strip_suffix(['k', 'm', 'g']) {
        Some(digits) if lower.ends_with('k') => (digits, 10),
        Some(digits) if lower.ends_with('m') => (digits, 20),
        Some(digits) => (digits, 30),
        None => (lower, 0),
    };
    let size = digits.trim().parse::<u32>().ok();
    size.and_then(|size| size.checked_mul(1 << shift))
        .ok_or_else(|| Error::invalid_argument(format!("{text:?} is no size of a dictionary")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_codecs_belong_together() {
        for info in FORMATS.iter().filter(|info| info.write.is_some()) {
            let codec = codec_of(info.id);
            assert_eq!(codec.is_none(), info.id == "tar");
            assert_eq!(stream_format(is_tar(info), codec), Some(info));
        }
    }

    #[test]
    fn sizes_have_units() {
        for (text, size) in [
            ("4096", 4096),
            ("64k", 65536),
            ("8M", 8 << 20),
            ("1 GiB", 1 << 30),
        ] {
            assert_eq!(dictionary_size(text).unwrap(), size, "{text}");
        }
        for text in ["", "M", "4G", "-1M", "99999999999999999999", "1.5M"] {
            assert!(dictionary_size(text).is_err(), "{text}");
        }
    }
}
