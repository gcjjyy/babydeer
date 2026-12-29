//! What kind of file something is, judging by its extension.
//!
//! The desktop app has the same table in `src/lib/kinds.ts` for files of which
//! it only knows the name.

use std::{collections::HashMap, sync::LazyLock};

use serde::{Deserialize, Serialize};

/// Numbered volumes can belong to any format.
pub(crate) const FIRST_VOLUME_EXTENSION: &str = "001";

/// Categories files are grouped by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Document,
    Image,
    Video,
    Audio,
    Code,
    Archive,
    Program,
    Other,
}

const EXTENSIONS: &[(Kind, &str)] = &[
    (
        Kind::Document,
        "pdf doc docx docm dot dotx dotm odt rtf txt md hwp hwpx hwt xls xlsx xlsm xltx xlsb ods csv \
         tsv ppt pptx pptm potx ppsx odp odg vsdx key numbers pages epub mobi azw3 djvu ps xps oxps \
         tex log",
    ),
    (
        Kind::Image,
        "jpg jpeg jpe jfif png gif webp avif heic heif bmp tif tiff svg ico icns psd ai eps raw cr2 \
         cr3 nef arw dng orf rw2 jxl qoi tga",
    ),
    (
        Kind::Video,
        "mp4 m4v mov mkv avi webm wmv flv mpg mpeg mts m2ts 3gp ogv vob",
    ),
    (
        Kind::Audio,
        "mp3 m4a aac flac wav ogg oga opus wma aif aiff mid midi ape mka",
    ),
    (
        Kind::Code,
        "js mjs cjs ts jsx tsx svelte vue html htm css scss less json json5 xml yaml yml toml \
         ini cfg conf rs c h cc cpp cxx hpp hh cs java kt kts swift go py pyi rb php pl lua sh bash \
         zsh fish bat cmd ps1 sql r m mm dart scala clj ex exs erl hs ml zig nim asm s cmake make mk \
         gradle lock patch diff ipynb wasm proto graphql",
    ),
    (
        Kind::Archive,
        "zip zipx 7z rar alz egg tar gz tgz bz2 tbz tbz2 xz txz zst tzst lz lz4 lzma br z lzh lha \
         arj ace cab iso img dmg wim jar war apk ipa deb rpm cpio xar pkg xip asar squashfs snap \
         isz daa lcd nrg vhd zpaq arc zoo bh ha pea uue",
    ),
    (
        Kind::Program,
        "exe msi dll so dylib sys com scr app appimage bin run elf o a lib class pyc",
    ),
];

impl Kind {
    /// In the order they are shown.
    pub const ALL: [Kind; 8] = [
        Kind::Document,
        Kind::Image,
        Kind::Video,
        Kind::Audio,
        Kind::Code,
        Kind::Archive,
        Kind::Program,
        Kind::Other,
    ];

    /// The kind of a file with this name or path.
    pub fn of(path: &str) -> Kind {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let Some((stem, extension)) = name.rsplit_once('.') else {
            return Kind::Other;
        };
        if stem.is_empty() {
            return Kind::Other;
        }
        // These aliases are for display only. Keep the executable-bit check for
        // them in is_program, which uses from_extension directly.
        const ARCHIVE_ALIASES: &str = "aes tlz pma bz uu xxe xpi i00 cue ccd mdf mds udf";
        let kind = Kind::from_extension(extension);
        if kind == Kind::Other
            && (extension == FIRST_VOLUME_EXTENSION
                || ARCHIVE_ALIASES
                    .split(' ')
                    .any(|alias| alias.eq_ignore_ascii_case(extension)))
        {
            return Kind::Archive;
        }
        kind
    }

    fn from_extension(extension: &str) -> Kind {
        static KINDS: LazyLock<HashMap<&str, Kind>> = LazyLock::new(|| {
            EXTENSIONS
                .iter()
                .flat_map(|(kind, list)| list.split(' ').map(|extension| (extension, *kind)))
                .collect()
        });
        let extension = extension.to_ascii_lowercase();
        KINDS
            .get(extension.as_str())
            .copied()
            .unwrap_or(Kind::Other)
    }

    /// Key of its name, see [`Texts`](crate::i18n::Texts).
    pub fn text_key(self) -> &'static str {
        match self {
            Kind::Document => "kinds.document",
            Kind::Image => "kinds.image",
            Kind::Video => "kinds.video",
            Kind::Audio => "kinds.audio",
            Kind::Code => "kinds.code",
            Kind::Archive => "kinds.archive",
            Kind::Program => "kinds.program",
            Kind::Other => "kinds.other",
        }
    }
}

/// Files of these types may do something when they are opened, besides those that are
/// programs by their kind.
const SCRIPTS: &str = "ahk action appinstaller applescript application appref-ms appx bash bat chm \
                       cmd command cpl csh desktop diagcab fish flatpakref gadget hta inf iqy jar \
                       jnlp js jse ksh library-ms lnk mpkg msc msix msixbundle msp mst oxt pif pkg \
                       pl ps1 ps1xml psc1 psm1 py pyw pyz rb reg scf scpt scptd scr sct search-ms \
                       searchconnector-ms settingcontent-ms sh shb shs slk terminal tool url vb \
                       vbe vbs website workflow ws wsc wsf wsh xbap xll zsh";

/// Whether opening a file means that something in it is carried out.
pub(crate) fn is_program(entry: &babydeer_core::Entry) -> bool {
    let name = entry
        .path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim_end_matches([' ', '.']);
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    static SCRIPTS_SET: LazyLock<std::collections::HashSet<&str>> =
        LazyLock::new(|| SCRIPTS.split_whitespace().collect());
    // A name such as ".exe" has no stem, but can still run on Windows.
    match Kind::from_extension(extension) {
        Kind::Program => true,
        _ if SCRIPTS_SET.contains(extension.to_ascii_lowercase().as_str()) => true,
        // Programs for Linux and macOS often have no extension, or something like "tool-1.2",
        // but a permission.
        Kind::Other => entry.meta.unix_mode.is_some_and(|mode| mode & 0o111 != 0),
        _ => false,
    }
}

/// Extracting a program does not launch it. Ask only when a name can
/// conceal what it is. Opening a program still uses the full is_program check.
pub(crate) fn has_deceptive_name(entry: &babydeer_core::Entry) -> bool {
    let mut previous = None;
    if entry
        .path
        .chars()
        .any(|c| babydeer_core::display::is_hidden(previous.replace(c), c))
    {
        return true;
    }
    let name = entry
        .path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim_end_matches([' ', '.']);
    let Some((stem, _)) = name.rsplit_once('.') else {
        return false;
    };
    is_program(entry)
        && matches!(
            Kind::of(stem.trim_end_matches([' ', '.'])),
            Kind::Image | Kind::Document | Kind::Audio | Kind::Video | Kind::Archive
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_names_that_hide_the_file_type() {
        let disguised = |name: &str| {
            has_deceptive_name(&babydeer_core::Entry {
                path: name.into(),
                ..Default::default()
            })
        };
        for name in [
            "install.exe",
            "program.v2.exe",
            "notes.pdf/run.cmd",
            "photos.tar.gz",
            "image.png",
            "🐕‍🦺.jpg",
        ] {
            assert!(!disguised(name), "{name}");
        }
        for name in [
            "report.PDF.exe",
            "image.jpg   .cmd",
            "a.zip.lnk",
            "a\u{202e}b.txt",
            "a\u{200b}b.png",
        ] {
            assert!(disguised(name), "{name}");
        }
    }

    #[test]
    fn names_are_classified_by_their_last_extension() {
        for (path, kind) in [
            ("보고서.HWP", Kind::Document),
            ("a.b/photo.JPeG", Kind::Image),
            ("backup.tar.gz", Kind::Archive),
            ("old.HA", Kind::Archive),
            ("disc.LCD", Kind::Archive),
            ("disk.vhd", Kind::Archive),
            ("folder.zip/readme", Kind::Other),
            (".gitignore", Kind::Other),
            (".zip", Kind::Other),
            ("no extension", Kind::Other),
            ("dots...", Kind::Other),
            ("c:\\x.dir\\setup.exe", Kind::Program),
        ] {
            assert_eq!(Kind::of(path), kind, "{path}");
        }
    }

    #[test]
    fn split_archives_legacy_formats_and_disc_images_are_grouped_with_archives() {
        let mut entry = babydeer_core::Entry {
            path: "program.bin".into(),
            ..Default::default()
        };
        assert_eq!(Kind::of(&entry.path), Kind::Program);
        assert!(is_program(&entry));
        assert_eq!(Kind::of("folder/.001"), Kind::Other);

        // Grouping these names must not suppress an executable file's warning.
        entry.meta.unix_mode = Some(0o755);
        for extension in "001 i00 aes tlz PMA bz uu xxe xpi CUE ccd mdf MDS udf".split(' ') {
            entry.path = format!("backup.{extension}");
            assert_eq!(Kind::of(&entry.path), Kind::Archive, "{extension}");
            assert!(is_program(&entry), "{extension}");
        }
    }

    #[test]
    fn no_extension_has_two_kinds() {
        let mut seen = HashMap::new();
        for (kind, list) in EXTENSIONS {
            for extension in list.split(' ') {
                assert_eq!(extension.trim(), extension);
                assert!(seen.insert(extension, kind).is_none(), "{extension}");
            }
        }
    }
}
