//! What kind of file something is, judging by its extension.
//!
//! The desktop app has the same table in `src/lib/kinds.ts` for files of which
//! it only knows the name.

use std::{collections::HashMap, sync::LazyLock};

use serde::{Deserialize, Serialize};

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
        static KINDS: LazyLock<HashMap<&str, Kind>> = LazyLock::new(|| {
            EXTENSIONS
                .iter()
                .flat_map(|(kind, list)| list.split(' ').map(|extension| (extension, *kind)))
                .collect()
        });
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let Some((stem, extension)) = name.rsplit_once('.') else {
            return Kind::Other;
        };
        if stem.is_empty() {
            return Kind::Other;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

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
