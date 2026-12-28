# Test archives

## `alzip/`: made by ALZip

From <https://github.com/alkegi/unalz>, folder `tests/data`, commit c6e10fe,
published under CC0-1.0. The password of the encrypted ones is `test1234`.

| File | What is special |
|---|---|
| `bzip2.alz`, `bzip2_dlz.alz` | method 1, the variant of bzip2, by an ALZip 4.9 |
| `deflate_empty.alz` | method 2, an empty file, random data that grew by 5 bytes |
| `dir_tree.alz` | a record for an empty folder |
| `enc_store.alz`, `enc_deflate.alz` | encrypted |
| `korean_names.alz` | `normal.alz` without the record of `large.txt` |
| `enc_korean_names.alz` | `zip20.alz` without the record of `large.txt`; an empty file in an encrypted archive |

The last two were cut down to keep this folder small. All other bytes are as
ALZip wrote them.

## `own/`: made for these tests

Written by a Python script that puts the records together byte by byte, for
cases of which no archive made by ALZip is available. Free to use for any
purpose. The time of all files is 2026-12-23 12:34:56 or 2026-10-15 16:14:58.

| File | What is special | Read by |
|---|---|---|
| `widths.alz` | size fields of 1, 2, 4 and 8 bytes | unalz 0.65, unar 1.10.1 |
| `standard_bzip2.alz` | method 1 with ordinary bzip2 data | unalz, unar |
| `obfuscated.alz` | method 3 | unar |
| `comment.alz` | a comment for the archive and one for the file | both, without showing the comments |
| `split.alz` … `.a01` | volumes of 96 bytes, cut within the data | unalz, unar |
| `nudged.alz`, `.a00` | wide size fields keep a cut away from the beginning of the data | unalz, unar |
| `carried.alz`, `.a00` | the first volume is one byte shorter for the same reason | unalz, unar |
