# EGG archives for the tests

`expected.txt` lists what an independent program finds in each archive: its path and
password, then a line for each entry with size, CRC-32, the time on the wall clock,
attributes (`r` read-only, `d` folder, or mode/owner/group of Unix), method and path. The
list was made with FultaArc (<https://github.com/rubidus-api/fultaarc_c_lib>). The entries it
does not support (names in old code pages, encrypted files in several blocks, the shapes of
other programs, DUMMY between entries) come from the script that made these archives.

## `alzip/`

Made with ALZip by the project unegg (<https://github.com/alkegi/unegg>), which has released
its test data to the public domain under CC0 1.0. `posix.egg` comes from ALZip for Android.
`enc_lea128.egg` and `enc_lea256.egg` are `lea128.egg` and `lea256.egg` of that project
without the 30 KB of the entry `large.txt`, and with the numbers of the files after it
reduced by one. Every other byte is unchanged.

| Archive | What it is for |
|---|---|
| `store5`, `deflate5`, `lzma5` | the same five files with each method |
| `optimal5` | the method chosen for each file: Store, AZO, Deflate and BZip2 |
| `azo` | AZO with the x86 filter |
| `bzip2_big` | several BZip2 blocks of 400 kB |
| `solid` | a solid archive |
| `enc_zip20`, `enc_aes128`, `enc_aes256` | encryption, with BZip2 and Deflate |
| `enc_lea128`, `enc_lea256` | LEA, and ENCRYPT records whose size is seven too large |
| `posix` | POSIX instead of Windows information |
| `empty_noblock` | an empty file |

## `synthetic/`

Written by a script of this project that is independent of the Rust code. They show what the
specification allows, or what other programs write, for which there is no small archive of
ALZip.

The Korean sample is the UTF-8 text `안녕하세요 소나무 - hello egg` with one LF
(38 bytes, CRC-32 `ad8d4cbf`). It fills the two code-page samples and
`한글 폴더/안녕.txt`, and ends `mixed.bin` in its own BZip2 block. The CRCs in
`expected.txt` for these entries were recalculated from the original inputs
with the new text.

The sample blocks were rebuilt with Python zlib, bz2 and lzma, and with
liblzma 5.8.3 for LZMA without an end marker. For encrypted entries the
fixture generator used MiniZip 1.2.11 (ZipCrypto), Python cryptography (AES)
and Crypto++ 8.8 (LEA). The multiblock cases encrypt all three packed blocks
as a single stream.

| Archive | What it is for |
|---|---|
| `areacode_cp949`, `areacode_cp932` | names in a code page. Both samples use the same Korean text with `소나무` |
| `comments` | comments of the archive and of an entry |
| `empty_archive` | no entries |
| `posix_info` | POSIX information of an executable file |
| `multiblock_mixed_methods` | a file in three blocks, each with another method |
| `lzma_with_eos`, `solid_lzma_with_eos` | LZMA data with an end mark |
| `foreign_shapes` | backslashes, folders marked in other ways, an empty block |
| `skip_prefix.vol1`, `dummy_prefix.vol1` | the first of only one volume |
| `split_store.vol*` | volumes that end within the data |
| `split_dummy.vol*`, `split_dummy_in_extras.vol*` | DUMMY records at the end of a volume |
| `enc_aes256_size_quirk` | ENCRYPT records whose size is seven too large |
| `enc_aes256_cp949_password` | a Korean password, in code page 949 |
| `enc_aes256_lzma`, `enc_zipcrypto_lzma` | encrypted LZMA data |
| `enc_aes256_multiblock`, `enc_zipcrypto_multiblock` | one encryption over several blocks |
| `enc_lea128`, `enc_lea256` | LEA over more than one file |
