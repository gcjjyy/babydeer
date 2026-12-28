# The EGG format

EGG is the archive format of ALZip, a Korean archiver by ESTsoft, and the successor of
ALZ. ESTsoft has published a specification, but it leaves out much of what a program
needs: how passwords become keys, what precedes LZMA data, how AZO works, and what ALZip
really writes. This page describes the format in our own words, says how sure we are of
each part, and what Baby Deer makes of it.

EGG, ALZ and ALZip are names of ESTsoft Corp. Baby Deer is not connected with ESTsoft.

Evidence:

- **[S]** ESTsoft's specification says so
- **[A]** seen in archives made by ALZip itself: about 320 archives with 2,275 entries,
  most of them from ALZip 8.0 and 12.30 for Windows, a few from ALZip for Android
- **[I]** other programs that were written independently read it the same way: FultaArc
  and the crate `unegg`
- **[B]** tried with Bandizip 8.03, which was run under Wine to see whether it opens an
  archive
- **[D]** only known from descriptions, without an archive to check it
- **[?]** not known; what we do is a guess

What Baby Deer writes has been unpacked by Bandizip, by FultaArc, by `unegg` 0.3.0 and by a
separate reader in Python: all methods and ciphers, volumes, solid archives, comments.
**It has not been tried with ALZip itself.** As a substitute, 321
archives of ALZip were taken apart and written again by Baby Deer. Of these, 318 came out
identical to the last byte, apart from the random number of the archive and an error of
ALZip 8.6 (see [ENCRYPT](#encrypt)). Two have a DUMMY record, which Baby Deer does not write
(see [Volumes](#volumes)). In the other one, the name of a folder had a `/` at its end,
which Baby Deer leaves out.

## Overview

An archive is a sequence of records. There is no directory: a list of the content is
made by going from entry to entry. All numbers are little-endian, except within AZO
data. Nothing is aligned. [S] [A]

```
archive = HEADER  prefix*  END  entry*  [COMMENT]  END
prefix  = SPLIT | SOLID | SKIP | DUMMY
entry   = FILE  extra*  END  block*
extra   = NAME | COMMENT | WINDOWS | POSIX | ENCRYPT | DUMMY
block   = BLOCK  END  data
```

Nothing follows the last END [A]. An archive without entries has 22 bytes.

| Record | Magic number | In the file | Size |
|---|---|---|---|
| HEADER | | `45 47 47 41` ("EGGA") | 14 |
| FILE | `0a8590e3` | `e3 90 85 0a` | 16 |
| BLOCK | `02b50c13` | `13 0c b5 02` | 18 |
| END | `08e28222` | `22 82 e2 08` | 4 |
| NAME | `0a8591ac` | `ac 91 85 0a` | generic |
| COMMENT | `04c63672` | `72 36 c6 04` | generic |
| WINDOWS | `2c86950b` | `0b 95 86 2c` | generic, 9 |
| POSIX | `1ee922e5` | `e5 22 e9 1e` | generic, 20 |
| ENCRYPT | `08d1470f` | `0f 47 d1 08` | generic, 17, 21 or 29 |
| SPLIT | `24f5a262` | `62 a2 f5 24` | generic, 8 |
| SOLID | `24e5a060` | `60 a0 e5 24` | generic, 0 |
| DUMMY | `07463307` | `07 33 46 07` | generic, any |
| SKIP | `ffff0000` | `00 00 ff ff` | generic, 8 |
| GLOBAL_ENCRYPT | `08d144a8` | `a8 44 d1 08` | [?], never seen |

A generic record is the magic number, a byte with flags, the size of its data, and the
data. The size has two bytes, or four if bit 0 of the flags is set. Unknown records can
be skipped that way. ALZip always writes 0 for the flags [A].

### HEADER

| Offset | Type | Meaning |
|---|---|---|
| 0 | 4 bytes | "EGGA" |
| 4 | u16 | version, `0100` |
| 6 | u32 | number of the archive or volume, not 0. Mostly random, but not unique [A] |
| 10 | u32 | 0 |

### FILE

| Offset | Type | Meaning |
|---|---|---|
| 0 | u32 | magic number |
| 4 | u32 | number of the entry; ALZip counts from 0 |
| 8 | u64 | unpacked size |

ALZip writes the records after it in the order NAME, COMMENT, WINDOWS or POSIX, ENCRYPT,
END [A]. Files without content, and folders, have neither ENCRYPT nor blocks, even if
everything else is encrypted [A]. Folders are only stored if they are empty [A].

### NAME

The path in UTF-8, relative, with `/` between folders [A]. ALZip's window adds a `/` to
the names of folders, its command line does not [A]. Bits in the flags allow other
forms, which no real archive uses:

- `08`: the name is in a code page, whose number (u16; 932 or 949, 0 for the one of the
  system) comes first. The size should include it [S]; some programs do not count it.
- `10`: a u32 comes before the name, the number of the entry with the path of the folder
  [S].
- `04`: the name is encrypted. Nobody says how [?].

### COMMENT

Text, in UTF-8 if the flags are 0 [S]. The 14 comments that we have from ALZip are plain
ASCII. Among the records of an entry it belongs to that entry, before the last END to
the archive [A].

### WINDOWS

| Offset | Type | Meaning |
|---|---|---|
| 0 | u64 | time of the last change in units of 100 ns since 1601 |
| 8 | u8 | attributes: `01` read-only, `02` hidden, `04` system, `08` link, `80` folder |

The specification says that the time is UTC. In reality it is **what the clock on the
wall showed**, in whole seconds [A] [I]. An archive from another time zone therefore
shows the local time of its origin. Nothing is known about entries with the attribute
for links; ALZip follows links and stores the files they point to [A].

### POSIX

Mode, user and group (u32 each) and the time in seconds since 1970 (u64). Only the
Android app writes it, and then instead of WINDOWS [A]. Whether that time is UTC is not
known [?]; Baby Deer takes it for local time as well. Bandizip does not open any archive
with this record, not even one of the Android app [B].

### BLOCK

| Offset | Type | Meaning |
|---|---|---|
| 4 | u8 | method: 0 Store, 1 Deflate, 2 BZip2, 3 AZO, 4 LZMA |
| 5 | u8 | hint; ALZip notes the level of the method here [A] |
| 6 | u32 | unpacked size |
| 10 | u32 | packed size |
| 14 | u32 | CRC-32 of the unpacked data, the same as in ZIP |

Then come END and the packed data. A file may have any number of blocks, each packed on
its own and with its own method. ALZip begins a new one after 3 GiB (`c0000000` bytes)
[A], other programs earlier. Bandizip unpacks all blocks of a file with the method of the
first one [B], so they should have the same.

## Solid archives

With SOLID in the prefix, all entries come first, without blocks. The blocks after them
hold the content of all files, one after the other. There is no checksum for a single
file. ALZip writes one block [A]; what it does with more than 3 GiB is not known [?].

ALZip says that solid archives can neither be split nor have a password, and Baby Deer
does not write such archives either. Bandizip opens solid archives with Store, Deflate
and LZMA, but none with BZip2 [B].

## Volumes

The volumes are called `NAME.vol1.egg`, `NAME.vol2.egg`, …, without leading zeros. A
self-extracting set begins with `NAME.vol1.exe`. [A] [I]

Each begins with HEADER, SPLIT and END, 33 bytes. SPLIT holds the numbers of the volume
before it and the one after it (u32 each), or 0 if there is none. What remains after
that prefix are the parts of one ordinary archive:

- Data may be cut anywhere, records never [S] [A].
- If a record does not fit into the rest of a volume, ALZip fills the rest with a DUMMY
  record, even between the records of an entry [A]. DUMMY needs 7 bytes; what ALZip does
  with a smaller rest is not known [?].
- All volumes but the last have exactly the size that was asked for [A].
- If everything fits into one volume, SKIP takes the place of SPLIT and eight zeros that
  of its numbers [A].

Few programs cope with DUMMY. Bandizip does not know it: without reporting an error, it
leaves out the file with the DUMMY, or all files from there on [B]. `unegg` 0.3.0 refuses
it between the records of an entry, where ALZip has been seen to write it; FultaArc refuses
it between entries. So Baby Deer does not write it. If a record does not fit, the volume ends
there, a few bytes early. Bandizip and `unegg` accept that between any two records [B] [I].
It has not been tried with ALZip, but nothing in an archive tells the size of the volumes,
so programs have to go by the sizes of the files [?].

Some programs look for the next volume by its number, in all files of the folder [I]. The
numbers Baby Deer writes depend on the content and on the size of the volumes.

## Self-extracting archives

The archive follows a Windows program and goes to the end of the file [I]. Baby Deer
searches for "EGGA" with a number that is not 0, four zeros, and the magic number of a
known record. We had no such file to try.

## Encryption

Each file is encrypted on its own, after packing. The names, sizes, times, comments and
CRC-32 of files remain readable. The encrypted data is as long as the packed data;
whatever else is needed is in ENCRYPT. If a file has several blocks, the cipher goes on
from one to the next, and there is one authentication code for all of them [I]. We have
no such file from ALZip. Bandizip agrees about ZipCrypto and AES, but reports an error for
files in several blocks with LEA [B].

### ENCRYPT

| Method | Cipher | Data after the byte for the method |
|---|---|---|
| 0 | ZipCrypto | 12 bytes encrypted header, u32 CRC-32 of the whole file |
| 1 | AES-128 | 8 bytes salt, 2 bytes check value, 10 bytes authentication code |
| 2 | AES-256 | 16 bytes salt, 2 bytes check value, 10 bytes authentication code |
| 5 | LEA-128 | as AES-128 |
| 6 | LEA-256 | as AES-256 |

Some versions of ALZip (8.6 according to FultaArc) write a size that is seven too large
[A] [I], so readers have to derive the size from the method. ALZip 8.0 only knows the
methods 0 to 2 [D]. AES-256 is what Baby Deer uses unless told otherwise.

### Passwords

ALZip converts the password to the code page of Windows [A] [I]: 949 on a Korean system,
1252 in Western Europe, with `?` for characters that it lacks. Baby Deer encodes new
passwords in code page 949 and warns if that is impossible. For reading it tries 949,
UTF-8 and other code pages.

### ZipCrypto

The cipher of old ZIP files. The header is ten random bytes followed by the two upper
bytes of the CRC-32 of the file [A]. It protects against nobody who takes some trouble,
and is only there for old programs.

### AES and LEA

As in the AE-2 encryption of WinZip, keys come from PBKDF2 with HMAC-SHA1 and 1000
rounds: a key for the cipher, one of the same length for authentication, and the two
bytes of the check value. The code is the beginning of the HMAC-SHA1 of the encrypted
data. Both ciphers are used in counter mode. [A] [I]

| | Counter of the first block | Byte order |
|---|---|---|
| AES | 1 | little-endian |
| LEA | 0 | big-endian |

LEA is a Korean standard, KS X 3246 and ISO/IEC 29192-2.

## Methods

**Store.** If a file does not become smaller, Baby Deer stores it, unless it is large.
ALZip keeps the packed data, even if it is longer [A].

**Deflate.** Without any header. ALZip uses zlib: 517 blocks are identical to what zlib
makes with the level that the hint says (2, 4, 5 or 6) [A].

**BZip2.** With its usual header, always with 400 kB per block, for which the hint is 4
[A]. 517 blocks are identical to the output of libbz2.

**LZMA.** Nine bytes come first; then follows LZMA data without an end mark [A]:

```
04 41            version 4.65 of the LZMA SDK
05 00            number of the following bytes
5d               lc = 3, lp = 0, pb = 2
00 00 00 01      size of the dictionary, always 16 MiB
```

The hint is 6 or 8. If the file is encrypted, so are these nine bytes [A] [I]. The
program for unpacking whose source ESTsoft has published (UnEGG 0.5) expects them
unencrypted, so it cannot unpack such files of ALZip. For this reason Baby Deer prefers
Deflate if there is a password. No archive with larger dictionaries than 16 MiB has been
seen.

**AZO.** A method of its own, described below. Baby Deer unpacks it but never writes it:
ESTsoft has a patent on packing it (KR 10-1049699, expected to end on 2029-07-17).
Nothing is lost by that, since each block names its method and ALZip only uses AZO when
it is told to choose a method by the type of the file.

## AZO

LZ77 with arithmetic coding, by ESTsoft. The numbers here are big-endian. This follows
the documentation of FultaArc, whose decoder is the basis of ours; all 25 blocks we have
are unpacked correctly. [A] [I]

```
31               version
flags            01: x86 filter
chunk*           u32 unpacked size, u32 packed size, u32 both combined with XOR, data
                 a chunk with sizes of 0 is the end
```

If both sizes are the same, the data is stored. Each chunk stands on its own. ALZip
makes them 512 KiB at most.

**Coder.** An arithmetic coder with 32 bits and carry-less interval halving, as
described by Witten, Neal and Cleary in 1987. The first bit of a byte is the highest;
zeros follow the end of the data. With `range = high - low + 1`, a bit whose probability
of being 0 is `p / 2^B` splits the interval at `low + (range >> B) * p`. A number of *n*
evenly distributed bits is decoded in one step: `t = range >> n`, `v = (code - low) /
t`, then `high = low + t * (v + 1) - 1` and `low = low + t * v`.

**Probabilities.** All begin at one half.

| Kind | B | Shift of the adaptation | Selected by |
|---|---|---|---|
| flag | 12 | 6 | the last eight values of the same flag |
| tree of *n* bits | 10 | 4 | the bits of the symbol so far, highest first |
| double tree | 10 | 4 | as a tree, and by a context |

A double tree has one tree for each context and one for each group of contexts. A
counter for each context says which one is used: the first if it is not negative. Both
trees learn each bit. After the symbol, the counter goes up if the first tree, after
learning, would have given the symbol a higher probability, and down if the second would
have. The products of the probabilities (out of 1024) are compared; both begin at 1 and
lose their lowest ten bits before a bit whenever one has reached 2^22.

**Symbols.** Four flags (`match`, `table`, `recent`, `repeat`), trees of one bit
(`recent1`, `repeat1`) and seven bits (`index7`, `distance7`), and two double trees:
`literal` with 8 bits, the byte before as context and groups of 32, and `length` with 7
bits, the slot of the distance as context and groups of 16.

```
first byte: literal with context 0; then until the chunk is full:
match = 0:       literal
match = 1, table = 1:
    recent = 1:  one of the last two indices, chosen by recent1
    recent = 0:  index7
    the table of the last 128 matches gives position and length; copy from that position
    this does not count as a new match, and leaves the last distances alone
match = 1, table = 0:
    repeat = 1:  one of the last two distances, chosen by repeat1
    repeat = 0:  slot from distance7, plus evenly distributed bits
    length:      slot from length, plus evenly distributed bits
    the match goes to the front of the table, with the position it is copied to
```

Whatever is used moves to the front of its list. In the beginning, the table holds the
position 0 with the lengths 2, 3, …, 129, the last indices are 0 and 1, and the last
distances 1 and 2.

| | Slot *g* | Bits *e* | First value |
|---|---|---|---|
| length | 0 to 39 | 0 | *g* + 2 |
| | 40 to 127 | (*g* − 32) >> 3 | 34 + 8 (2^*e* − 1) + ((*g* − 32) & 7) 2^*e* |
| distance | 0 to 19 | 0 | *g* + 1 |
| | 20 to 127 | (*g* − 16) >> 2 | 17 + 4 (2^*e* − 1) + ((*g* − 16) & 3) 2^*e* |

**x86 filter.** For every `e8` or `e9` in a chunk, except in its last four bytes, the
four bytes after it are the target of a jump if the last of them is `00` or `ff`. The
offset of the `e8` or `e9` in the chunk is subtracted from them, and the highest byte
becomes `ff` if bit 24 of the result is set, otherwise `00`. The search goes on after
the five bytes, whether they were changed or not. ALZip uses the filter for files that
begin with "MZ" [A].

## Deviations that readers should accept

| What | Who writes it |
|---|---|
| ENCRYPT with a size that is seven too large | ALZip 8.6 |
| `/` at the end of the names of folders | ALZip |
| names with `\`, folders with the attribute `10`, small blocks, a block of size 0 | macegg |
| an end mark in LZMA data | tools based on liblzma |
| code page not counted in the size of NAME | test files of EggDotNet |
| DUMMY in place of SPLIT, several NAME records, no NAME | allowed by the specification |

## What Baby Deer writes

- LZMA from level 5 on, Deflate below that and whenever there is a password, unless a
  method is chosen. A dictionary other than 16 MiB has to be asked for.
- With LZMA, files of more than 64 MiB are cut into blocks of that size (four times the
  dictionary if that is larger), because only one thread can work on each. With LEA they
  stay in one piece.
- All blocks of a file have the same method. A file that looks as if it was compressed
  already is stored.
- WINDOWS for every entry. POSIX in addition only on request, as no program is known to
  expect both, and Bandizip opens no archive with it.
- Files of Unix without permission to write get the attribute "read-only".
- The files that links point to, as ALZip does it. Devices and the like are left out.
- A solid archive if it is asked for, or if the archive being edited is solid. With Store
  and BZip2 the files are packed one by one all the same.
- The number of the archive follows from its records instead of being random, so that the
  same files always give the same archive, unless there is a password.
- Editing an archive keeps the packed data of all other entries as it is, including AZO
  and encrypted data. Only the files of a solid archive are packed again if some are
  added or removed.

## Damaged archives

There is no second list of the content that could replace what is lost, but every record
begins with a magic number. Baby Deer reports a damaged name, comment, Windows or POSIX
tag if exactly one byte differs and the missing field fits its position, flags, length
and the start of the next record. Recovery uses the corrected tag for unencrypted
metadata. Other unknown extensions are still skipped.

If the user wants to open a damaged archive, Baby Deer goes on
behind the damaged place at the next bytes that are a possible record and lead to
another one. An entry whose name is lost is called `file_` and its number. If the size
of a block is wrong, its data ends where the next record begins. Files of which a volume
is missing are listed, and only reading them is an error.

## Limits

Names and comments have at most 65,535 bytes with the short size that ALZip writes.
Blocks have less than 4 GiB. The size of a file has 64 bits, the number of entries 32.

## Sources

- Archives made by ALZip that the author of the Rust crate `unegg` has published under
  CC0: <https://github.com/alkegi/unegg>. Some of them are among our tests.
- More archives made by ALZip, in the tests of
  [EggDotNet](https://github.com/akolman/EggDotNet),
  [unegg](https://github.com/blurfx/unegg) in Go and
  [alzgg](https://github.com/seb3773/alzgg). They were only looked at; nothing else of
  the last two, which have no licence, was used.
- FultaArc, MIT licence, with notes on the format and the decoder for AZO that ours is
  based on: <https://github.com/rubidus-api/fultaarc_c_lib>
- ESTsoft's page about the format, with the specification and the conditions for using
  it: <https://altools.co.kr/service/FAQ?no=262>
- The patent on packing AZO: <https://patents.google.com/patent/KR101049699B1/ko>
