# Archive reader checks

## EGG and ALZ test files

These checks require Python 3.9 or later and a local Baby Deer CLI. Owners of
licensed ALZip or Bandizip installations can use either reader independently.
The script only starts Baby Deer.

### Generate the cases

Run from the repository root. Choose a new directory outside the checkout.

```sh
python3 scripts/interop/corpus.py generate ../reader-test --babydeer target/release/babydeer
python3 scripts/interop/corpus.py verify ../reader-test/babydeer
```

On Windows, use `py -3` and the path to `babydeer.exe`. Omit `--babydeer` if
the command is already on PATH.

The generator checks archive settings, extracts each case with Baby Deer and
writes the first-volume names and SHA-256 hashes to `manifest.json`. Each case
has a unique marker, Korean names, UTF-8 text, binary data, an empty folder
and an empty file. Input bytes are reproducible. Encryption uses fresh random
values, so archive hashes can differ.

| Format | Cases |
|---|---|
| EGG | Store, Deflate, BZip2, LZMA, solid Deflate, AES-128/256, LEA-128/256, ZipCrypto, split Store, split AES-256 |
| ALZ | Store, Deflate, ZipCrypto, split Store, split ZipCrypto |

### Check another reader

1. Open the first file for each case in `reader-test/archives/<case>/`.
   Keep all parts together. Start with `.vol1.egg` or `.alz` for split cases.
2. Extract directly into the empty `reader-test/alzip/<case>/` or
   `reader-test/bandizip/<case>/` directory. Preserve paths and disable any
   automatic wrapper folder. The first folder should be `아기사슴`. Use
   **babydeer-test** for encrypted cases. ALZ names use CP949.
3. After extraction finishes, run the corresponding check.

```sh
python3 scripts/interop/corpus.py verify ../reader-test/alzip
python3 scripts/interop/corpus.py verify ../reader-test/bandizip
python3 scripts/interop/corpus.py verify ../reader-test/alzip --case egg-split
```

The verifier reconstructs expected files from the script. Missing or extra
entries, links, reparse points and changed contents fail verification. Record
the reader version, OS, case, any unsupported feature and the exact error.

The generation step checks Baby Deer's own reader and writer. Record each
external reader's results separately.

## Bandizip 8.03 Beta for Windows under Wine

This comparison used Baby Deer 1.1.0 (`0bdb721`) and the Windows x64
`bz.exe` with `ark.x64.dll` (both 8.3.0.1, build 95583). The console ran
under Wine 8.0 on x86-64 Linux, with a separate prefix per locale, no network
and read-only inputs. The results describe this build under Wine. The GUI
and native Windows were outside this test.

For each case, use a fresh output directory. Check both the exit status
and the extracted names and bytes. A failed extraction may leave a file.

```text
bz t archive
bz x -y -o:output archive
babydeer test --json archive
babydeer extract --folder never -o other-output archive
```

### EGG and ALZ

With `ko_KR.UTF-8`, Bandizip extracted all 12 EGG and 5 ALZ cases above.
The verifier checked the full trees, including split archives and empty
folders. With `C.UTF-8`, all 12 EGG cases passed. For all 5 ALZ cases the
command returned success but the Korean filenames were wrong. Interpreting
the displayed names as CP437 bytes and decoding those bytes as CP949
reproduced the original paths. All file contents matched.

Both readers also tested and extracted the same bytes from ALZip's
[`azo.egg` and `optimal5.egg`](../crates/babydeer-egg/tests/fixtures/alzip).
This covers reading AZO. The console's list of creation formats omits EGG.

### ZIP and ZIPX

For the writer check, use a UTF-8 file containing 2,048 repetitions of
`아기사슴과 반디집의 호환성 검사` followed by LF on each line (94,208 bytes).
Run `bz c -fmt:zipx bandi.zipx sample.txt`. It used XZ (95), and Baby Deer
reproduced the input. In the other direction, run
`babydeer create -m METHOD output.zipx sample.txt` once per method.
Bandizip reproduced the input for all seven choices, `store`, `deflate`,
`bzip2`, `lzma`, `zstd`, `xz` and `ppmd`.

Both readers also agreed on the [ZIP fixtures](../crates/babydeer-zip/tests/fixtures)
`7zip-methods.zip`, `7zip-xz.zip` and `winzip-zstd.zipx`.

| Further inputs | Bandizip | Baby Deer 1.1.0 |
|---|---|---|
| MP3 (94) and JPEG (96), one WinZip 21 archive each | Both output hashes matched | Both returned `unsupported_method` |
| WavPack (97), 11 synthetic archives | All output hashes matched | All returned `unsupported_method` |

The table records the released build. The current reader extracts all three
methods. Creation methods are unchanged. The following checks use the same
engine as the desktop app.

| ZIPX method | Current extraction checks |
|---|---|
| 94 | Both the WinZip 21 MP3 and [54 synthetic packMP3 1.0g cases](https://github.com/bwhitn/unpackio/blob/b70a5e23e75c83f045593e2106a26d9f62b2245f/CORPUS.md#L196-L232) matched the original bytes. They cover MPEG-1 Layer III, fixed and variable bitrates, mono and stereo, ID3, CRC and bit reservoirs. |
| 96 | The WinZip 21 sequential JPEG matched its source SHA-256. Additional tests cover separate colour scan dimensions, metadata after EOI and an absent EOI after the complete scan. |
| 97 | Lossless WavPack 4 and 5 with a RIFF/WAVE wrapper, up to 16 channels of integer PCM or 32-bit float. The [WAV fixtures](../crates/babydeer-zip/tests/fixtures/wavpack) also test metadata and padding. Hybrid, DSD and headerless streams are outside this reader. |

For 94 and 96 the decoder holds the packed and reconstructed data in memory
within the decoder budget. Method 97 reads one block group at a time. The
[regression samples](../crates/babydeer-zip/tests/fixtures) include the two
WinZip archives. For the other MP3 cases, wrap each PMP stream in a single
method-94 ZIP entry with the original MP3 length and CRC, then compare the
extracted file with the original MP3.

For 94 and 96, decode the base64 archives from
[unpackio's MIT test corpus](https://github.com/bwhitn/unpackio/blob/b70a5e23e75c83f045593e2106a26d9f62b2245f/CORPUS.md#L133-L168).
Check the archive and extracted file against its SHA-256 table. Bandizip's
`data/ArkLicense.txt` identifies a separate [MIT-0 decoder for method 94](https://github.com/johnsonjh/infozip-av/tree/dbaf78b0ab418e5174264764c49ed044733cb1de/unzip60/wzmp3-src).

For 97, use the [ten WavPack 4.80.0 test streams](https://github.com/bwhitn/unpackio/blob/b70a5e23e75c83f045593e2106a26d9f62b2245f/CORPUS.md#L275-L358)
and a WavPack 5.4.0 encoding of one second of silence (44,100 Hz, mono,
16-bit PCM). Wrap each complete `.wv` stream in a single ZIP entry with
method 97, version needed 20, flags 0, and the original WAV's size and
CRC-32. Compare the **entire** WAV, including metadata after the audio.
These containers were built for the test. Only the 94 and 96 samples above
came directly from WinZip 21.

### RAR

Use the [RAR fixtures and their documented test password](../crates/babydeer-rar/tests/fixtures/README.md).
Check `notes.txt` against the [generated contents](../crates/babydeer-rar/tests/rar/files.rs).

| Archive | Bandizip | Baby Deer 1.1.0 |
|---|---|---|
| `rar2-password.rar` | Correct file with the supplied password | Unsupported RAR 2.0 encryption |
| `rar4-password.rar`, `rar5-password.rar` | Both passed | Both passed with identical files |
| `rar2.rar` with comments | CRC error on `notes.txt` in both locales | Correct file |
| `rar5-stored.rar` with a recovery record | Passed | Passed with identical file |
| Damaged copy of `rar5-stored.rar` | CRC error, retained the damaged file | Checksum error, no output file by default |

To make the last case, replace only the **first** UTF-8 occurrence of
`안녕하세요` with `안녕하세오` in a copy. Leave the second occurrence in
the recovery record intact. Neither normal extraction restored the original
bytes. Bandisoft's [repair tool documentation](https://kr.bandisoft.com/bandizip/help/repair-archive/)
lists ZIP as its supported format.

The current reader also extracts `rar2-password.rar` using its published test
password. Its decrypted compressed bytes match the corresponding entry in
`rar2.rar`. Checks with DOS RAR 1.402, 1.55 and 2.06 archives covered stored,
compressed, solid, encrypted and split members. For the DOS cases, use the
[junrar test archives](https://github.com/junrar/junrar/tree/51ea7dc09262bd56cd191159acddea31bee65c5b/src/test/resources/com/github/junrar)
named `rar14-password-*`, `rar15-password-*`, `rar20-password-*`,
`rar14-solid-password.rar` and those in `volumes/rar14`. The
[fixture author](https://github.com/junrar/junrar/issues/293) used
`password` for these encrypted samples. The
[early RAR tests](../crates/babydeer-rar/tests/rar/early.rs) exercise the two
older header layouts, the rolling checksum, password handling and split reads.

For the damaged RAR 5 copy above, `babydeer repair` in the current build
recovered `folder/한글.txt` into a separate ZIP. Its contents matched the
undamaged file. Ordinary `test` still reported `checksum_mismatch`. The
[recovery tests](../crates/babydeer-rar/tests/rar/recovery.rs) also cover
classic RAR parity, conflicting damage in one group and invalid records.
See [repair](CLI.md#repair) for the supported layouts.

### Older archives

With the Korean locale, compare the relative names and SHA-256 hashes of
regular files in the [legacy](../crates/babydeer-legacy/tests/fixtures) and
[RAR](../crates/babydeer-rar/tests/fixtures) cases below. Use the first volume
and keep its siblings in the same folder. Baby Deer listed, tested and extracted
these 41 inputs and the four LZH archives described below.

| Cases | Result with Bandizip |
|---|---|
| ARJ methods 0 through 4, volumes, comments, protected | Same files in all eight cases |
| ARJ DOS, Unix, chapters | DOS data matched, with a different Korean filename. Unix returned success with no regular files. Chapters yielded six files where Baby Deer extracted the latest revision |
| LHA LH1, LH2, LH3, Unix LH7, MorphOS comment, LArc subdirectory | Same files |
| LHARK LH7, UNLHA32 LHX, OS/2 level 3, OS-9 level 2, LArc initial dictionary, ICE | Test and extraction failed |
| PMarc PM2 | Same contents. A trailing period in the name became an underscore |
| ARC basic and squash, ACE LZ77, blocked and comments | Same files |
| ACE CP437 | Same contents with a different name |
| PAK (two), ZOO, HA (three) | Unrecognized |
| RAR 2 volumes and audio, RAR 4 changed, RAR 5 stored | Same files |
| RAR 2 with comments | CRC error as described above |

For the other four cases, create LZH archives with Baby Deer using CP949
names and each of Store, LH5, LH6 and LH7. Bandizip reproduced the Korean
names and the file contents in all four.

### Optical discs

Use the [image fixtures](../crates/babydeer-images/tests/fixtures/README.md)
and the layouts in the [disc tests](../crates/babydeer-images/tests/discs.rs).
For the synthetic discs, start with an ISO containing `readme.txt` and
`한글.txt`. For mixed discs, append 20 sectors of silence as the second track.
Run each check once per entry point, keeping any companion files beside it.
Baby Deer listed, tested and extracted all 23 cases below.

| Entry points | Result with Bandizip |
|---|---|
| Plain ISO, Korean ISO, UDF bridge, Mode 1 BIN and MDF, Mode 2 BIN, data MDF with MDS | Same regular files |
| CUE (Mode 1 with 2,048 or 2,352 bytes, Mode 2 with 2,336 or 2,352), mixed CUE, mixed CCD, data and mixed MDS, CDSpace LCD | Unrecognized when opened directly |
| Mode 1 MDF with 96 bytes of subchannel data per sector | Test and extraction failed |
| Mixed BIN, IMG, MDF and NRG | Extracted the data files. Baby Deer also produced `[AUDIO]/Track 02.wav` |
| Multisession ISO | Same file contents with uppercase names |
| zisofs | Returned the 106-byte compressed file. Baby Deer expanded it to 24,000 bytes |

For a separate split-image check, cut the plain ISO every 16,383 bytes so
the first part ends before the volume descriptor. Name the parts `sample.i00`,
`sample.i01` and so on. Bandizip reproduced the ISO's files when opening
`sample.i00`. Baby Deer 1.1.0 could not open this set. With the split image
reader, opening the first, second or last part reproduced the same names and
SHA-256 hashes. The [ISO tests](../crates/babydeer-images/tests/iso.rs) also
check uppercase extensions, absent and short pieces, unrelated files after
the last part, and images containing only UDF.

The [CDSpace LCD notes](formats/lcd.md) distinguish the original converter
sample from the synthetic multi-track and multi-session tests.

### Filename extensions

The following 61 checks cover one example per extension. Run `list`, `test`
and `extract` with Baby Deer. Use a new output folder each time. For a file
created by Baby Deer, compare the bytes with the original text file. For the
two empty volumes, expect zero entries.

| Inputs | Extensions |
|---|---|
| Create an archive or compress a single UTF-8 text file with Baby Deer | 7z, alz, br, bz, bz2, cab, egg, gz, jar, lha, lz, lz4, lzh, lzma, tar, tbz, tbz2, tgz, tlz, txz, xz, z, zip, zipx, zpaq, zst |
| Copy a ZIP, JAR or XAR under another name to check container recognition | apk, ipa, xpi, war, pkg, xip |
| Disc layouts above, stored ISZ, ISO split every 65,536 bytes as `disc.iso.001` etc. and every 16,383 bytes as `disc.i00` etc. | bin, ccd, cue, img, iso, isz, lcd, mdf, mds, nrg, 001, i00 |
| Decompress `zlib.dmg.gz` and `rewritable.udf.gz` | dmg, udf |
| A stored member from the [BH tests](../crates/babydeer-legacy/tests/archives/bh.rs) and the reader fixtures | ace, aes, arc, arj, asar, bh, deb, pea, pma, rar, uu, uue, wim, xar, xxe |

Baby Deer 1.1.0 passed 60 checks, missing only I00. The build with the split
image reader passed all 61. Package tests cover the container only. They do
not check installation or signatures.

With these samples, `bz t` returned zero in 51 cases. It reported unknown
format for `version3.txt.aes` with the documented password, `windows.pea`,
LCD, CCD, CUE and MDS. It returned an error for the 2,448-byte MDF and
`rar2.rar` with comments. For `several.uu` under both UU and UUE, it printed
`Total errors: 0` and returned 2. These exit codes alone say nothing about
other variants or whether the extracted bytes would match.
