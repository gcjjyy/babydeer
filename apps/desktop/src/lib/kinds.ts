/**
 * The kind of a file by its extension.
 *
 * Entries of an archive come with their kind. This is for the files a job is
 * working on, of which only the path is known.
 */
import type { Kind } from "./api/types";

/** The first numbered volume can belong to any format. */
export const FIRST_VOLUME_EXTENSION = "001";

const EXTENSIONS: Record<Exclude<Kind, "other">, string> = {
  document:
    "pdf doc docx docm dot dotx dotm odt rtf txt md hwp hwpx hwt xls xlsx xlsm xltx xlsb ods csv " +
    "tsv ppt pptx pptm potx ppsx odp odg vsdx key numbers pages epub mobi azw3 djvu ps xps oxps " +
    "tex log",
  image:
    "jpg jpeg jpe jfif png gif webp avif heic heif bmp tif tiff svg ico icns psd ai eps raw cr2 " +
    "cr3 nef arw dng orf rw2 jxl qoi tga",
  video: "mp4 m4v mov mkv avi webm wmv flv mpg mpeg mts m2ts 3gp ogv vob",
  audio: "mp3 m4a aac flac wav ogg oga opus wma aif aiff mid midi ape mka",
  code:
    "js mjs cjs ts mts jsx tsx svelte vue html htm css scss less json json5 xml yaml yml toml " +
    "ini cfg conf rs c h cc cpp cxx hpp hh cs java kt kts swift go py pyi rb php pl lua sh bash " +
    "zsh fish bat cmd ps1 sql r m mm dart scala clj ex exs erl hs ml zig nim asm s cmake make mk " +
    "gradle lock patch diff ipynb wasm proto graphql",
  archive:
    "zip zipx 7z rar alz egg tar gz tgz bz2 tbz tbz2 xz txz zst tzst lz lz4 lzma br z lzh lha " +
    "arj ace cab iso img dmg wim jar war apk ipa deb rpm cpio xar pkg xip asar squashfs snap " +
    "isz daa lcd nrg vhd zpaq arc zoo bh ha pea uue aes tlz pma bz uu xxe xpi " +
    `i00 cue ccd mdf mds udf ${FIRST_VOLUME_EXTENSION}`,
  program: "exe msi dll so dylib sys com scr app appimage bin run elf o a lib class pyc",
};

const kinds = new Map<string, Kind>();
for (const [kind, extensions] of Object.entries(EXTENSIONS)) {
  for (const extension of extensions.split(" ")) kinds.set(extension, kind as Kind);
}

export function kindOf(path: string): Kind {
  const dot = path.lastIndexOf(".");
  if (dot <= Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1) return "other";
  return kinds.get(path.slice(dot + 1).toLowerCase()) ?? "other";
}
