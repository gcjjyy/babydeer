//! ZIP under its different names, and how to recognise it.

use babydeer_core::{
    Result,
    format::{CipherInfo, Confidence, ExtraInfo, FormatInfo, MethodInfo, Probe, WriteCaps},
    source::SourceExt,
};

use crate::{
    directory::find_end,
    methods::{self, method},
    records::{CENTRAL, DESCRIPTOR, END, END_LEN, End, LOCAL, NOT_SPLIT, local_start},
};

const DEFLATE: MethodInfo = MethodInfo {
    id: "deflate",
    name: "Deflate (every program)",
    levels: true,
};
// Zopfli is an alternative encoder for ordinary Deflate streams (method 8).
const ZOPFLI: MethodInfo = MethodInfo {
    id: "zopfli",
    name: "Zopfli (Deflate)",
    levels: true,
};
const STORE: MethodInfo = MethodInfo {
    id: "store",
    name: "Store (no compression)",
    levels: false,
};
const XZ: MethodInfo = MethodInfo {
    id: "xz",
    name: "XZ (Bandizip, WinZip, 7-Zip)",
    levels: true,
};
const ZSTD: MethodInfo = MethodInfo {
    id: "zstd",
    name: "Zstandard (WinZip, 7-Zip 24 and later)",
    levels: true,
};
const LZMA: MethodInfo = MethodInfo {
    id: "lzma",
    name: "LZMA (Bandizip, WinZip, 7-Zip, Python)",
    levels: true,
};
const BZIP2: MethodInfo = MethodInfo {
    id: "bzip2",
    name: "BZip2 (Bandizip, WinZip, 7-Zip, Info-ZIP, Python)",
    levels: true,
};
const PPMD: MethodInfo = MethodInfo {
    id: "ppmd",
    name: "PPMd, for text (Bandizip, WinZip, 7-Zip)",
    levels: true,
};

/// Whether programs work with the archives as they are, without unpacking them. Some
/// insist on files that are not compressed, or on their positions.
pub(crate) fn is_used_directly(format: &FormatInfo) -> bool {
    matches!(format.id, "jar" | "zip-based")
}

/// The number of a method in the format.
pub(crate) fn method_number(id: &str) -> Option<u16> {
    let numbers = [
        ("store", method::STORE),
        ("deflate", method::DEFLATE),
        (ZOPFLI.id, method::DEFLATE),
        ("bzip2", method::BZIP2),
        ("lzma", method::LZMA),
        ("zstd", method::ZSTD),
        ("xz", method::XZ),
        ("ppmd", method::PPMD),
    ];
    numbers
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(id))
        .map(|(_, number)| *number)
}

const ARCHIVE: WriteCaps = WriteCaps {
    methods: &[DEFLATE, STORE],
    encryption: &[
        CipherInfo::AES_256,
        CipherInfo::AES_192,
        CipherInfo::AES_128,
        CipherInfo::ZIP_CRYPTO,
    ],
    ascii_passwords: true,
    volumes: true,
    comment: true,
    symlinks: true,
    edit: true,
    multiple_entries: true,
    extra: &[
        ExtraInfo {
            key: "names",
            values: "cp949|cp932",
            description: "code page for names and passwords, e.g. cp949, for programs that \
                          do not know Unicode; others still see the Unicode names",
        },
        ExtraInfo {
            key: "split",
            values: "zip|pieces",
            description: "volumes named .z01, .z02, ..., .zip (`zip`, the default) or \
                          .zip.001, .zip.002, ... (`pieces`)",
        },
    ],
    ..WriteCaps::NONE
};

/// What applications can read that use ZIP for their own purposes.
const PLAIN: WriteCaps = WriteCaps {
    encryption: &[],
    ascii_passwords: false,
    volumes: false,
    extra: &[],
    ..ARCHIVE
};

pub(crate) const FORMATS: &[FormatInfo] = &[
    FormatInfo {
        id: "zip",
        name: "ZIP",
        extensions: &["zip"],
        mime_types: &["application/zip", "application/x-zip-compressed"],
        write: Some(WriteCaps {
            methods: &[DEFLATE, ZOPFLI, STORE],
            ..ARCHIVE
        }),
    },
    FormatInfo {
        id: "zipx",
        name: "ZIPX",
        extensions: &["zipx"],
        mime_types: &["application/x-zipx", "application/x-zip-compressed-zipx"],
        write: Some(WriteCaps {
            methods: &[XZ, ZSTD, LZMA, BZIP2, PPMD, DEFLATE, STORE],
            ..ARCHIVE
        }),
    },
    FormatInfo {
        id: "jar",
        name: "Java archive",
        extensions: &["jar", "war", "ear", "aar"],
        mime_types: &["application/java-archive", "application/x-java-archive"],
        write: Some(PLAIN),
    },
    FormatInfo {
        id: "cbz",
        name: "Comic book archive",
        extensions: &["cbz"],
        mime_types: &["application/vnd.comicbook+zip", "application/x-cbz"],
        write: Some(PLAIN),
    },
    // Documents and programs that are ZIP archives inside. They can be looked into and
    // changed. Creating them takes more than packing files, hence no methods to choose
    // from.
    FormatInfo {
        id: "zip-based",
        name: "Document or app based on ZIP",
        extensions: &[
            // Office
            "docx",
            "docm",
            "dotx",
            "dotm",
            "xlsx",
            "xlsm",
            "xltx",
            "xltm",
            "xlsb",
            "pptx",
            "pptm",
            "potx",
            "potm",
            "ppsx",
            "ppsm",
            "vsdx",
            "hwpx",
            "odt",
            "ods",
            "odp",
            "odg",
            "ott",
            "ots",
            "otp",
            "oxt",
            "epub",
            "xps",
            "oxps",
            "kmz",
            "3mf",
            "usdz",
            // Programs
            "apk",
            "apks",
            "xapk",
            "apkm",
            "aab",
            "ipa",
            "appx",
            "msix",
            "appxbundle",
            "msixbundle",
            "xpi",
            "crx",
            "vsix",
            "nupkg",
            "whl",
            "mcpack",
            "mcaddon",
            "mcworld",
        ],
        mime_types: &[
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "application/hwp+zip",
            "application/vnd.oasis.opendocument.text",
            "application/vnd.oasis.opendocument.spreadsheet",
            "application/vnd.oasis.opendocument.presentation",
            "application/epub+zip",
            "application/vnd.android.package-archive",
            "application/x-xpinstall",
        ],
        write: Some(WriteCaps {
            methods: &[],
            ..PLAIN
        }),
    },
];

/// Decide whether a file is a ZIP archive, and of which kind.
pub(crate) fn probe(probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
    let named = FORMATS.iter().find(|f| probe.has_extension(f.extensions));
    let confidence = recognise(probe, named.is_some())?;
    Some((named.unwrap_or(&FORMATS[0]), confidence))
}

fn recognise(probe: &Probe<'_>, has_name: bool) -> Option<Confidence> {
    let head = probe.head;
    if is_local_header(head) {
        return Some(Confidence::CERTAIN);
    }
    let marked = [DESCRIPTOR, NOT_SPLIT].iter().any(|m| head.starts_with(m));
    if marked && is_local_header(&head[4..]) {
        return Some(Confidence::CERTAIN);
    }
    if head.starts_with(&END) {
        let end = End::parse(head)?.0;
        let is_empty = end.entries == 0 && end.directory_size == 0;
        return Some(if is_empty {
            Confidence::CERTAIN
        } else {
            Confidence::WEAK
        });
    }
    // The last file of a split archive begins with anything. Other data can also be in
    // front of an archive: a program that unpacks it, or a picture as a disguise.
    if has_name {
        match find_end(probe.source, &[0]) {
            Ok(Some(_)) => return Some(Confidence::STRONG),
            Ok(None) if contains_header(head) => return Some(Confidence::NAME_ONLY),
            _ => return None,
        }
    }
    has_plain_end(probe)
        .unwrap_or(false)
        .then_some(Confidence::WEAK)
}

fn is_local_header(bytes: &[u8]) -> bool {
    if !bytes.starts_with(&LOCAL) {
        return false;
    }
    // Some programs blank or forge parts of the header. What must be right is the
    // method, or else nothing can be unpacked.
    local_start(bytes).is_none_or(|(header, _)| methods::is_known(header.method))
}

fn contains_header(head: &[u8]) -> bool {
    head.windows(4).any(|four| four == LOCAL || four == CENTRAL)
}

/// Whether the file ends with the end record of an archive without a comment.
fn has_plain_end(probe: &Probe<'_>) -> Result<bool> {
    let tail = probe.tail(END_LEN)?;
    let Some((end, 0)) = End::parse(&tail) else {
        return Ok(false);
    };
    let last = probe.source.size() - tail.len() as u64;
    let start = last.checked_sub(end.directory_size);
    Ok(match start {
        Some(start) if end.entries > 0 => probe.source.read_up_to_at(start, 4)? == CENTRAL,
        _ => false,
    })
}
