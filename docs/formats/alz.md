# The ALZ format

ALZ is the older of the two archive formats of ALZip, a Korean archiver by
ESTsoft. ESTsoft has never published a description. This page says how the format
works as far as Baby Deer needs to know, and how sure we are of each part.

Evidence:

- **[A]** seen in archives made by ALZip itself: 128 archives with 278 members, most
  of them by versions 8.0 and 12.30
- **[P]** concluded from what other programs accept: `unalz`, The Unarchiver,
  Bandizip
- **[D]** only known from somebody else's description, without an archive to check
  it
- **[T]** tested by us: archives written by Baby Deer were read by `unalz` 0.65 and
  `unar` 1.10.1

## Overview

An archive is a header, one record per file, and an end record. There is no
central directory. To list an archive one goes from record to record; to delete,
rename or add files one copies records. All numbers are little-endian.

```
ALZ 01 | version | volume number
BLZ 01 | fields | name | packed data
BLZ 01 | fields | name | packed data
...
CLZ 01 | 0 | 0 | CLZ 02
```

## Volume header, 8 bytes [A]

| Offset | Type | Meaning |
|---|---|---|
| 0 | 4 bytes | `41 4C 5A 01`, "ALZ" and 1 |
| 4 | u16 | version, 10 in all archives |
| 6 | u16 | number of the volume: 0 for `.alz`, 1 for `.a00` and so on |

## Member record [A]

*N* is the width of the size fields, *M* the length of the name.

| Offset | Type | Meaning |
|---|---|---|
| 0 | 4 bytes | `42 4C 5A 01`, "BLZ" and 1 |
| 4 | u16 | *M* |
| 6 | u8 | attributes |
| 7 | u32 | time of the last change |
| 11 | u8 | bit 0: encrypted; bits 4 to 7: *N*, one of 0, 1, 2, 4 and 8 |
| 12 | u8 | 0 |
| 13 | u8 | method |
| 14 | u8 | 0 |
| 15 | u32 | CRC-32 of the unpacked data, the same as in ZIP |
| 19 | *N* bytes | packed size |
| 19 + *N* | *N* bytes | unpacked size |
| 19 + 2*N* | *M* bytes | name |
| | 12 bytes | header of the cipher, only if encrypted |
| | | packed data; the next record follows immediately |

If *N* is 0, the fields from offset 13 to the unpacked size do not exist and the
name begins at offset 13. This is the case for empty files, also in encrypted
archives, and for folders.

ALZip takes *N* = 2 if both sizes are at most 65,535, then 4, then 8. It never uses
1. Other programs accept any *N* that is large enough [P], [T].

**Attributes** are the lower eight bits of the Windows attributes: 0x01 read-only,
0x02 hidden, 0x04 system, 0x10 folder, 0x20 archive. Files have 0x20, sometimes
0x00, so 0x10 is the only bit that tells a folder. Whether ALZip ever stores hidden
and system is unknown.

**Time** is an MS-DOS date in the upper and an MS-DOS time in the lower half, in
local time. Odd seconds are rounded down.

**Names** are bytes in the ANSI code page of the computer, normally CP949 (also
known as UHC). There is no hint which one it is. Components are separated by `/`;
old versions are said to have written `\` [P]. Folders have no trailing slash.
Characters that the code page lacks were replaced by `?`. The Unarchiver guesses the
code page and fails with rare Korean syllables; `unar -e windows-949` helps [T].

**Folders** have a record only if they are empty. This matters: `unalz` makes an empty
file of a folder's record. If files that belong into this folder follow, it cannot
create them and stops [T].

## Methods

| Number | Method | |
|---|---|---|
| 0 | stored | [A] |
| 1 | a variant of bzip2, used until ALZip 4.9 [P] | [A] |
| 2 | Deflate as in ZIP, used since ALZip 5 [P] | [A] |
| 3 | "obfuscated" Deflate | [P] |

ALZip keeps method 2 even if the data grows. Baby Deer writes 0 and 2 only.

### Method 1 [A]

This is bzip2 without redundant parts, joined bit by bit:

| | bzip2 | ALZ |
|---|---|---|
| Beginning | `BZh` and the block size | nothing; the block size is always 900,000 |
| Block | 48-bit marker, CRC-32, 1 bit "randomised" | 32-bit marker `DLZ\x01` |
| End | 48-bit marker, CRC-32 | 32-bit marker `DLZ\x02` |

Everything inside of a block is the same. The second and later markers can begin at
any bit. We have only seen data with a single block; that there is no padding
between blocks follows from the source code of `unalz` [P].

The Unarchiver expects ordinary bzip2 data here, beginning with `BZh`. Baby Deer reads
both. `unalz` as packaged by Debian and Ubuntu (0.65-9) is built with the ordinary
bzip2 library and also fails with the variant [T].

### Method 3 [P]

Deflate in which the lengths of the code length codes of dynamic blocks come in a
different order. In standard Deflate it is 16, 17, 18, 0, 8, 7, ... Here it depends
on the unpacked size:

```
p = size mod 16
order = 0, 1, 2 ... 18
for i in 0 to 18:
    j = 3 * (i mod 6) + p
    if j > 18: j = j mod 18
    exchange order[i] and order[j]
```

Only The Unarchiver has published this. Bandizip supports the method as well, `unalz`
does not. We know of no archive that uses it. The decoder of Baby Deer was checked
against data that The Unarchiver can read.

## Encryption [A]

The cipher is the traditional one of ZIP ("ZipCrypto"), applied to the packed data.
As in ZIP, 12 encrypted bytes precede the data. Of these

- the first ten are random (ALZip uses the same ten for all files of an archive;
  Baby Deer does not),
- the eleventh and the twelfth are the third and the fourth byte of the CRC-32
  field, that is, its upper half. Most programs check the twelfth only.

Unlike in ZIP, the packed size **does not include** the 12 bytes.

The password is used in the ANSI code page. ALZip is said to refuse Korean ones [D].
Names, sizes and times are not encrypted. The cipher is weak: whoever knows a dozen
bytes of the packed data can calculate the keys. It keeps out the curious, nobody else.

Some programs know a bit 3 next to the encryption bit, with which the twelfth byte
comes from the time instead of the checksum [P]. ALZip does not set it.

## End record, 16 bytes [A]

| Offset | Type | Meaning |
|---|---|---|
| 0 | 4 bytes | `43 4C 5A 01`, "CLZ" and 1 |
| 4 | u32 | size of the comments [D], 0 in all archives |
| 8 | u32 | unknown, 0 in all archives |
| 12 | 4 bytes | `43 4C 5A 02` at the end of the archive, `43 4C 5A 03` if another volume follows |

## Comments [D]

Comments are said to stand in front of the end record: `45 4C 5A 01` ("ELZ" and 1),
then for each comment

| Type | Meaning |
|---|---|
| u32 | number of the member, 0xFFFFFFFF for the archive |
| u16 | length |
| bytes | text in the ANSI code page |

No archive with comments has been found. Baby Deer shows them but does not write them,
because `unalz` calls such an archive corrupted [T].

## Volumes [A]

The first volume is `name.alz`, the next ones are `name.a00` to `name.a99`,
`name.b00` to `name.z99`. ALZip handles 2,600 volumes according to ESTsoft [D], `unalz`
1,000 and The Unarchiver 201 [P]. The smallest size we have seen is 64 KiB.

Each volume begins with the header and ends with the end record described above. What
is in between, 24 bytes less than the size of the volume, is simply cut out of the
stream of records. A file has one record, no matter how many volumes it covers.

Whether there is another volume is told by the end record, not by the presence of a
file: a stray `name.a00` next to a complete `name.alz` does not belong to it. The
Unarchiver ignores this and shows the files of both [T], so old volumes should not be
left lying around.

### Where not to cut [T]

`unalz` 0.65 loses its place if a volume begins exactly with a member record, or with
the packed data of a member. Everything that follows is missing, in the first case
without any message. With small volumes and many files this does happen. Baby Deer
avoids it:

1. If a cut would fall on the beginning or the end of the data of a member, the member
   gets the next larger *N*. This moves both.
2. If that does not help, the last byte before the cut, or the last two, move to the
   next volume, which makes this one shorter.

Both are allowed by the format, and `unalz` and The Unarchiver read the result. How
ALZip itself deals with this is unknown: in its archives that we have seen, all cuts are
far inside of the data of a file.

## Self-extracting archives [D]

ALZip can make them. We have not seen one. Baby Deer looks for the volume header behind
the program.

## What Baby Deer writes

- Method 2, or 0 if that is not larger; the smallest *N* that ALZip would use, except
  as described under "Where not to cut".
- Names in composed form (NFC) in CP949. A character that does not fit is written as
  its Unicode number: `😀.txt` becomes `&#128512;.txt`. This is what other programs
  show. Baby Deer turns it back into the character. To keep that unambiguous, an `&`
  in front of something that looks like such a number becomes `&#38;`, and nothing is
  turned back that would not have been written this way. If a component becomes
  longer than 255 bytes, the characters are replaced by `_` and a checksum of the
  name is added, `name~1a2b3c4d.txt`. Both cases cause a warning.
- Records for empty folders only, after all files.
- At most 2,600 volumes, with a warning if there are more than 201. There is also a
  warning if a file is left that some programs would take for the next volume.
- Times before 1980 become 1980-01-01, with a warning. Permissions, owners, links and
  the times of folders with content cannot be stored.

When an archive is edited, the records of the remaining files are copied as they are.
New names are written in the code page of the old ones.

## Damaged archives

Records do not refer to each other, so damage does not spread. Baby Deer searches for the
next `42 4C 5A 01` followed by a header that makes sense: known method, possible *N*,
name without control characters, sizes that fit together. In front of it, it unpacks the
last file to find out whether its size or its name was damaged.

A single wrong bit turns `BLZ` into `CLZ`, or a file into a folder. So an end record
counts only if all of it is there, and a folder with content is a file. Names, times and
attributes have no checksum; nobody can notice damage to them.

## Other programs

| | ALZip | Bandizip | unalz 0.65 | The Unarchiver |
|---|---|---|---|---|
| methods 0 and 2 | yes | yes | yes | yes |
| method 1 | yes | yes | depends on how it was built | no |
| method 3 | yes, since 5.51 | yes | no | yes |
| encryption | yes | yes | yes | no |
| volumes | 2,600 | yes | 1,000 | 201 |
| creates ALZ | yes | no | no | no |

The columns of ALZip and Bandizip follow what their makers say. Neither program was
available for tests.

## Sources

- The archives and the notes on the format published under CC0 by the author of the
  Rust crate `unalz`: <https://github.com/alkegi/docs>,
  <https://github.com/alkegi/unalz>. A few of the archives are among our tests.
- More archives made by ALZip, in the tests of
  [EggDotNet](https://github.com/akolman/EggDotNet),
  [unegg](https://github.com/blurfx/unegg) and
  [alzgg](https://github.com/seb3773/alzgg). They were only looked at; nothing else of
  the last two, which have no licence, was used.
- `unalz` by kippler, zlib licence: <https://github.com/kippler/unalz>
- The Unarchiver, LGPL; read for facts, no code was used:
  <https://github.com/MacPaw/XADMaster>
- Bandizip, supported features and history:
  <https://kr.bandisoft.com/bandizip/help/how-to-open-alz-and-egg-files/>,
  <https://kr.bandisoft.com/bandizip/history/>
- ESTsoft on volumes and comments, 2008:
  <https://web.archive.org/web/20080202105623id_/http://www.altools.com:80/ALTools/ALZip/Features/Split-Archives.aspx>
