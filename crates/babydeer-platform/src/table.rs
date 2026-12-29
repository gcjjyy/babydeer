//! The file types Baby Deer registers with the operating system.
//!
//! This is the only place where they are listed. What installers need to know about
//! them is generated from here, see `resources/README.md`.
//!
//! Some types are missing on purpose. Documents such as `docx` and `epub` are ZIP
//! files, but nobody wants an archiver for them. `pak` and `dat` are used by many
//! programs for something else, `a` and `lib` belong to compilers.
//! Only the first part of a split set (`001` or `i00`) gets a file association.
//!
//! Sources: extensions and MIME types from shared-mime-info 2.5.1, type identifiers
//! from the lists of macOS and from programs that declare the types already.

use crate::types::Group::{self, Disc, Essential, More};

/// Reverse domain name of the program; the prefix of everything that needs a
/// name nobody else has.
pub const APP_ID: &str = "io.github.gcjjyy.babydeer";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    Macos,
    Linux,
}

/// Decides how a type is described: "ZIP archive", "ISO disc image".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Archive,
    Disc,
    Package,
    Encoded,
    /// The first part of a file that was split.
    Split,
}

/// Uniform type identifier: how macOS calls a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uti {
    /// Declared by macOS itself.
    System(&'static str),
    /// Used by other programs, whose declaration has to be repeated.
    Known(&'static str),
    /// Nobody has declared the type yet. The prefix [`APP_ID`] is left out.
    Own(&'static str),
    /// None is declared: macOS only looks at the last extension, so there is
    /// nothing to say about `tar.lz`.
    None,
}

impl Uti {
    pub fn id(self) -> Option<String> {
        match self {
            Uti::System(id) | Uti::Known(id) => Some(id.to_owned()),
            Uti::Own(name) => Some(format!("{APP_ID}.{name}")),
            Uti::None => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FileType {
    /// Types with the same id are chosen together, see `Association`.
    pub id: &'static str,
    pub group: Group,
    offered: u8,
    /// Short name, the same in every language.
    pub name: &'static str,
    pub kind: Kind,
    extensions: &'static str,
    mime: &'static str,
    pub uti: Uti,
}

impl FileType {
    /// Without the first dot.
    pub fn extensions(&self) -> impl Iterator<Item = &'static str> + use<> {
        self.extensions.split(' ')
    }

    /// The extensions Windows and macOS can tell apart. Both only look at the last
    /// one: `a.tar.gz` is a `gz` file for them.
    pub fn last_extensions(&self) -> impl Iterator<Item = &'static str> + use<> {
        self.extensions().filter(|e| !e.contains('.'))
    }

    /// The picture of files of this type, without the extension of the file it is in.
    /// Types that are only in the menu have none.
    pub fn icon(&self) -> Option<&'static str> {
        let is_offered = self.is_offered(System::Windows) || self.is_offered(System::Macos);
        self.last_extensions().next().filter(|_| is_offered)
    }

    /// Names of the type on Linux: the present one first, then those of older
    /// versions of shared-mime-info.
    pub fn mime(&self) -> impl Iterator<Item = &'static str> + use<> {
        self.mime.split_whitespace()
    }

    /// Baby Deer can become the default program for the type on this system. If not,
    /// it is only in the menu: a double click has another meaning there.
    pub fn is_offered(&self, system: System) -> bool {
        self.offered & bit(system) != 0
    }

    /// The type gets the menu entries for archives.
    pub fn is_in_menu(&self, system: System) -> bool {
        // Elsewhere it is no program, but still hardly ever an archive.
        self.id != "exe" || system == System::Windows
    }
}

const fn bit(system: System) -> u8 {
    match system {
        System::Windows => W,
        System::Macos => M,
        System::Linux => L,
    }
}

/// Types that are chosen together. There is always at least one.
pub type Choice = &'static [FileType];

/// What the user can choose from on a system.
pub fn choices(system: System) -> impl Iterator<Item = Choice> {
    let choices = TYPES.chunk_by(|a, b| a.id == b.id);
    choices.filter(move |types| types.iter().any(|t| t.is_offered(system)))
}

const W: u8 = 1;
const M: u8 = 2;
const L: u8 = 4;
const ALL: u8 = W | M | L;
const MENU: u8 = 0;

use Kind::{Archive, Encoded, Package, Split};
use Uti::{Known, Own};

/// A column for each field, in their order.
#[expect(clippy::too_many_arguments)]
const fn row(
    id: &'static str,
    group: Group,
    offered: u8,
    name: &'static str,
    kind: Kind,
    extensions: &'static str,
    mime: &'static str,
    uti: Uti,
) -> FileType {
    FileType {
        id,
        group,
        offered,
        name,
        kind,
        extensions,
        mime,
        uti,
    }
}

const NO_UTI: Uti = Uti::None;
const fn mac(id: &'static str) -> Uti {
    Uti::System(id)
}

/// Windows, macOS and Linux mount disc images, install packages and start programs
/// with a double click. Each type is therefore only offered where nobody expects
/// something else of it.
#[rustfmt::skip]
pub const TYPES: &[FileType] = &[
    row("zip",  Essential, ALL, "ZIP",      Archive, "zip",               "application/zip application/x-zip application/x-zip-compressed", mac("public.zip-archive")),
    row("zip",  Essential, ALL, "ZIPX",     Archive, "zipx",              "application/zip",                                      Known("com.winzip.zipx-archive")),
    row("7z",   Essential, ALL, "7z",       Archive, "7z",                "application/x-7z-compressed",                          Known("org.7-zip.7-zip-archive")),
    row("rar",  Essential, ALL, "RAR",      Archive, "rar",               "application/vnd.rar application/x-rar application/x-rar-compressed", Known("com.rarlab.rar-archive")),
    row("egg",  Essential, ALL, "EGG",      Archive, "egg",               "application/x-egg",                                    Own("egg-archive")),
    row("alz",  Essential, ALL, "ALZ",      Archive, "alz",               "application/x-alz",                                    Known("com.altools.alz-archive")),
    row("tar",  Essential, ALL, "TAR",      Archive, "tar",               "application/x-tar application/x-gtar",                 mac("public.tar-archive")),
    row("gz",   Essential, ALL, "GZ",       Archive, "gz",                "application/gzip application/x-gzip",                  mac("org.gnu.gnu-zip-archive")),
    row("gz",   Essential, ALL, "TAR.GZ",   Archive, "tgz tar.gz",        "application/x-compressed-tar",                         mac("org.gnu.gnu-zip-tar-archive")),
    row("bz2",  Essential, ALL, "BZ2",      Archive, "bz2 bz",            "application/x-bzip2 application/x-bzip1 application/x-bzip application/bzip2", mac("public.bzip2-archive")),
    row("bz2",  Essential, ALL, "TAR.BZ2",  Archive, "tbz2 tbz tar.bz2",  "application/x-bzip2-compressed-tar application/x-bzip1-compressed-tar application/x-bzip-compressed-tar", mac("public.tar-bzip2-archive")),
    row("xz",   Essential, ALL, "XZ",       Archive, "xz",                "application/x-xz",                                     mac("org.tukaani.xz-archive")),
    row("xz",   Essential, ALL, "TAR.XZ",   Archive, "txz tar.xz",        "application/x-xz-compressed-tar",                      mac("org.tukaani.tar-xz-archive")),
    row("zst",  Essential, ALL, "ZST",      Archive, "zst",               "application/zstd",                                     Known("org.zstandard.zstd")),
    row("zst",  Essential, ALL, "TAR.ZST",  Archive, "tzst tar.zst",      "application/x-zstd-compressed-tar",                    Own("tar-zst-archive")),
    row("lzh",  Essential, ALL, "LZH",      Archive, "lzh lha",           "application/x-lha application/x-lzh-compressed",       Known("cx.c3.lha-archive")),
    row("001",  Essential, ALL, "001",      Split,   "001",               "application/x-split-archive",                          Own("split-archive")),

    row("cab",  More, ALL,      "CAB",      Archive, "cab",               "application/vnd.ms-cab-compressed",                    Known("com.microsoft.cab-archive")),
    row("arj",  More, ALL,      "ARJ",      Archive, "arj",               "application/x-arj",                                    Known("cx.c3.arj-archive")),
    row("pma",  More, ALL,      "PMA",      Archive, "pma",               "application/x-pmarc",                                  Own("pmarc-archive")),
    row("arc",  More, W,        "ARC",      Archive, "arc",               "application/x-arc",                                    NO_UTI),
    row("aes",  More, W,        "AES",      Archive, "aes",               "",                                                     NO_UTI),
    row("ace",  More, ALL,      "ACE",      Archive, "ace",               "application/x-ace",                                    Known("com.winace.ace-archive")),
    row("zoo",  More, ALL,      "ZOO",      Archive, "zoo",               "application/x-zoo",                                    Known("cx.c3.zoo-archive")),
    row("bh",   More, ALL,      "BH",       Archive, "bh",                "application/x-bh",                                     Own("blakhole-archive")),
    row("ha",   More, ALL,      "HA",       Archive, "ha",                "application/x-ha",                                     Own("ha-archive")),
    row("pea",  More, ALL,      "PEA",      Archive, "pea",               "application/x-pea",                                    Own("pea-archive")),
    row("zpaq", More, ALL,      "ZPAQ",     Archive, "zpaq",              "application/x-zpaq",                                   Own("zpaq-archive")),
    row("br",   More, ALL,      "BR",       Archive, "br",                "application/x-brotli",                                 Own("brotli-archive")),
    row("br",   More, ALL,      "TAR.BR",   Archive, "tbr tar.br",        "application/x-brotli-compressed-tar",                  Own("tar-br-archive")),
    row("lz4",  More, ALL,      "LZ4",      Archive, "lz4",               "application/x-lz4",                                    Own("lz4-archive")),
    row("lz4",  More, ALL,      "TAR.LZ4",  Archive, "tar.lz4",           "application/x-lz4-compressed-tar",                     NO_UTI),
    row("lzma", More, ALL,      "LZMA",     Archive, "lzma",              "application/x-lzma",                                   Known("org.tukaani.lzma-archive")),
    row("lzma", More, ALL,      "TAR.LZMA", Archive, "tlz tar.lzma",      "application/x-lzma-compressed-tar",                    Own("tar-lzma-archive")),
    row("lz",   More, ALL,      "LZ",       Archive, "lz",                "application/x-lzip",                                   Own("lzip-archive")),
    row("lz",   More, ALL,      "TAR.LZ",   Archive, "tar.lz",            "application/x-lzip-compressed-tar",                    NO_UTI),
    row("z",    More, ALL,      "Z",        Archive, "z",                 "application/x-compress",                               mac("public.z-archive")),
    row("z",    More, ALL,      "TAR.Z",    Archive, "taz tar.z",         "application/x-tarz",                                   Known("cx.c3.compress-tar-archive")),
    row("cpio", More, ALL,      "CPIO",     Archive, "cpio",              "application/x-cpio",                                   mac("public.cpio-archive")),
    row("xar",  More, ALL,      "XAR",      Archive, "xar",               "application/x-xar",                                    mac("com.apple.xar-archive")),
    row("asar", More, ALL,      "ASAR",     Archive, "asar",              "application/x-asar",                                   Own("electron-asar")),
    row("deb",  More, W | M,    "DEB",      Package, "deb",               "application/vnd.debian.binary-package application/x-deb application/x-debian-package", Known("org.debian.deb-archive")),
    row("rpm",  More, W | M,    "RPM",      Package, "rpm",               "application/x-rpm application/x-redhat-package-manager", Known("com.redhat.rpm-archive")),
    row("pkg",  More, W,        "PKG",      Package, "pkg",               "application/x-xar",                                    mac("com.apple.installer-package-archive")),
    row("xip",  More, W,        "XIP",      Package, "xip",               "application/x-xar",                                    NO_UTI),
    row("uu",   More, ALL,      "UUE",      Encoded, "uue uu",            "text/x-uuencode",                                      mac("public.uuencoded-archive")),
    row("xxe",  More, ALL,      "XXE",      Encoded, "xxe",               "application/x-xxencode",                               Own("xxencoded-archive")),
    row("b64",  More, ALL,      "MIME",     Encoded, "b64 mim",           "application/x-mime-encoded",                           Own("mime-encoded-archive")),
    row("hqx",  More, ALL,      "BinHex",   Encoded, "hqx bhx",           "application/mac-binhex40",                             mac("com.apple.binhex-archive")),
    row("iso",  Disc, L,        "ISO",      Kind::Disc, "iso",            "application/vnd.efi.iso application/x-cd-image application/x-iso9660-image", mac("public.iso-image")),
    row("dmg",  Disc, W | L,    "DMG",      Kind::Disc, "dmg",            "application/x-apple-diskimage",                        mac("com.apple.disk-image-udif")),
    row("nrg",  Disc, ALL,      "NRG",      Kind::Disc, "nrg",            "application/x-nrg",                                    Known("com.nero.nrg-image")),
    row("isz",  Disc, ALL,      "ISZ",      Kind::Disc, "isz",            "application/x-isz",                                    Own("isz-image")),
    row("daa",  Disc, ALL,      "DAA",      Kind::Disc, "daa",            "application/x-daa",                                    Own("daa-image")),
    row("lcd",  Disc, ALL,      "LCD",      Kind::Disc, "lcd",            "application/x-cdspace-lcd",                            Own("cdspace-lcd-image")),
    row("i00",  Disc, ALL,      "I00",      Kind::Disc, "i00",            "application/x-split-disc-image",                       Own("split-disc-image")),
    row("ccd",  Disc, ALL,      "CCD",      Kind::Disc, "ccd",            "application/x-clonecd-control",                        Own("clonecd-control")),
    row("mds",  Disc, ALL,      "MDS",      Kind::Disc, "mds",            "application/x-media-descriptor",                       Own("media-descriptor")),
    // These extensions are also used for music, databases and arbitrary binaries.
    // Keep each choice separate and avoid claiming a generic system type.
    row("cue",  Disc, W | L,    "CUE",      Kind::Disc, "cue",            "application/x-cue",                                    NO_UTI),
    row("bin",  Disc, W,        "BIN",      Kind::Disc, "bin",            "",                                                     NO_UTI),
    row("mdf",  Disc, W,        "MDF",      Kind::Disc, "mdf",            "",                                                     NO_UTI),
    row("udf",  Disc, ALL,      "UDF",      Kind::Disc, "udf",            "application/x-udf-image",                              Own("udf-image")),
    row("wim",  Disc, ALL,      "WIM",      Kind::Disc, "wim swm esd",    "application/x-ms-wim",                                 Own("wim-image")),


    // Only in the menu, on every system.
    row("vhd",  Disc, MENU,     "VHD",      Kind::Disc, "vhd",            "application/x-vhd",                                    NO_UTI),
    row("sfs",  Disc, MENU,     "SquashFS", Kind::Disc, "squashfs sqfs sfs", "application/vnd.squashfs",                          NO_UTI),
    row("jar",  More, MENU,     "JAR",      Package, "jar war ear",       "application/java-archive application/x-java-archive",  mac("com.sun.java-archive")),
    row("apk",  More, MENU,     "APK",      Package, "apk apks xapk aab", "application/vnd.android.package-archive",              NO_UTI),
    row("ipa",  More, MENU,     "IPA",      Package, "ipa",               "",                                                     mac("com.apple.itunes.ipa")),
    row("msi",  More, MENU,     "MSI",      Package, "msi msp",           "application/x-msi",                                    Known("com.microsoft.msi-installer")),
    row("msix", More, MENU,     "MSIX",     Package, "msix msixbundle appx appxbundle", "application/msix application/appx",      NO_UTI),
    row("xpi",  More, MENU,     "XPI",      Package, "xpi crx vsix",      "application/x-xpinstall",                              NO_UTI),
    row("whl",  More, MENU,     "WHL",      Package, "whl nupkg gem crate", "",                                                   NO_UTI),
    row("cbz",  More, MENU,     "CBZ",      Archive, "cbz cbr cb7 cbt",   "application/vnd.comicbook+zip application/x-cbz application/vnd.comicbook-rar application/x-cbr application/x-cb7 application/x-cbt", NO_UTI),
    row("chm",  More, MENU,     "CHM",      Archive, "chm",               "application/vnd.ms-htmlhelp application/x-chm",        NO_UTI),
    row("ar",   More, MENU,     "AR",       Archive, "ar",                "application/x-archive",                                NO_UTI),
    row("img",  Disc, MENU,     "IMG",      Kind::Disc, "img ima",        "application/vnd.efi.img application/x-raw-disk-image", mac("com.apple.disk-image-ndif")),
    // Installers and archives that extract themselves.
    row("exe",  More, MENU,     "EXE",      Package, "exe",               "",                                                     NO_UTI),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn nothing_is_listed_twice() {
        let mut seen = BTreeSet::new();
        for t in TYPES {
            for extension in t.extensions() {
                assert!(seen.insert(extension), "{extension} is listed twice");
                assert_eq!(extension, extension.to_lowercase());
            }
        }
        let mut utis = BTreeSet::new();
        assert!(
            TYPES
                .iter()
                .filter_map(|t| t.uti.id())
                .all(|id| utis.insert(id))
        );
        // Types that belong together have to follow each other.
        let mut ids = BTreeSet::new();
        for types in TYPES.chunk_by(|a, b| a.id == b.id) {
            assert!(ids.insert(types[0].id), "{} is in two places", types[0].id);
            assert!(types.iter().all(|t| t.offered == types[0].offered));
            assert!(types.iter().all(|t| t.group == types[0].group));
        }
    }

    /// Whoever has double-clicked on a file must not hear that nobody knows its format.
    #[test]
    fn everything_listed_can_be_opened() {
        let engine = babydeer_formats::engine();
        let known: BTreeSet<&str> = engine
            .formats()
            .flat_map(|f| f.extensions)
            .copied()
            .collect();
        let unknown: Vec<&str> = TYPES
            .iter()
            .flat_map(FileType::extensions)
            // Many formats can be split, and be part of a program.
            .filter(|extension| !matches!(*extension, "001" | "exe") && !known.contains(extension))
            .collect();
        assert!(unknown.is_empty(), "no format knows {unknown:?}");
    }

    #[test]
    fn menus_include_disc_tracks_and_archive_aliases() {
        for system in [System::Windows, System::Macos, System::Linux] {
            let extensions: BTreeSet<_> = TYPES
                .iter()
                .filter(|t| t.is_in_menu(system))
                .flat_map(FileType::last_extensions)
                .collect();
            for name in [
                "lcd", "bin", "cue", "mdf", "mds", "ccd", "img", "i00", "pma", "xip",
            ] {
                assert!(extensions.contains(name), "{name} on {system:?}");
            }
            assert!(!extensions.contains("i01"));
        }
    }

    #[test]
    fn windows_users_can_opt_into_extra_types_individually() {
        for (group, names) in [
            (Disc, "bin cue mdf mds ccd lcd i00"),
            (More, "arc aes pma xip"),
        ] {
            for name in names.split(' ') {
                assert!(
                    choices(System::Windows).any(|choice| {
                        choice[0].group == group
                            && choice.iter().flat_map(FileType::extensions).eq([name])
                    }),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn systems_keep_what_a_double_click_does_there() {
        let offered = |system| -> Vec<&str> { choices(system).map(|types| types[0].id).collect() };
        let (windows, macos, linux) = (
            offered(System::Windows),
            offered(System::Macos),
            offered(System::Linux),
        );
        for system in [System::Linux, System::Windows, System::Macos] {
            for id in ["ha", "lcd"] {
                assert!(offered(system).contains(&id));
            }
            assert!(!offered(system).contains(&"vhd"));
            assert!(TYPES.iter().any(|t| t.id == "vhd" && t.is_in_menu(system)));
        }
        for mounted in ["iso", "img", "vhd"] {
            assert!(!windows.contains(&mounted) && !macos.contains(&mounted));
        }
        for installed in ["dmg", "pkg", "ipa"] {
            assert!(!macos.contains(&installed));
        }
        for installed in ["deb", "rpm", "pkg"] {
            assert!(!linux.contains(&installed));
        }
        for started in ["exe", "msi", "jar", "apk", "msix"] {
            assert!(
                ![&windows, &macos, &linux]
                    .iter()
                    .any(|s| s.contains(&started))
            );
        }
        for everywhere in ["zip", "7z", "rar", "egg", "alz", "gz", "001"] {
            assert!(
                [&windows, &macos, &linux]
                    .iter()
                    .all(|s| s.contains(&everywhere))
            );
        }
    }
}
