# Test archives

Nearly all of them were made with the official programs of RARLAB from files that
the tests compute again to compare them, see `tests/rar/files.rs`. All files have
the time 2009-02-13 23:31:30.1234567 UTC and belong to `root`; `notes.txt` has
the mode 0640, `hard.txt` is a hard link to it and `link` a symbolic one,
`folder/empty` is an empty folder.

The password is `pw`, and `abcdefghijklmnopqrstuvwxyz0123456789ABCD` for
`rar4-long-password.rar`.

## RAR 2.90 for Windows, under Wine

The switches `-idp -cfg- -y` were always given, too.

| File | Commands and switches | What is special |
|---|---|---|
| `rar2.rar` | `a -r`, then `c` and `cf` | comments of the archive and of `notes.txt` inside of the headers, no mark at the end |
| `rar2-audio.rar` | `a -s -mmf`, then `a -s -mmf -apagain` | method for sound; the data of some files, even of an empty one, ends with the table for the next one |
| `rar2-volumes.rar`, `.r00`, `.r01` | `a -s -v1000b` | volumes that do not tell their number |
| `rar2-password.rar` | `a -ppw` | RAR 2 encryption of the compressed `notes.txt` from `rar2.rar`, with two bytes of padding |

## RAR 4.20 for Linux

The switches `-cfg- -idq -y` were always given, too.

| File | Commands and switches | What is special |
|---|---|---|
| `rar4-filters.rar` | `a -m5 -mct-` for `jumps` and `delta`, `-mce+` for `calls`, `-mca+` for `audio`, `-mcc+` for `rgb`, `-mci+` for `itanium` | one of the filter programs in each folder |
| `rar4-text.rar` | `a -m5 -mct+ -s` | PPMd, with filters for `code.bin` |
| `rar4-password.rar` | `a -ppw` | |
| `rar4-solid-password.rar` | `a -ppw -s` | |
| `rar4-long-password.rar` | `a -p` | see `src/crypto.rs` |
| `rar4-hidden.rar`, `.r00` to `.r02` | `a -hppw -s -vn -v1500b` | encrypted headers, old names of volumes |
| `rar4-hidden-link.rar` | `a -hppw -ol` | an encrypted link, with encrypted headers |
| `rar4-password-link.rar` | `a -ppw -ol` | the same without |
| `rar4-volumes.part01.rar` to `.part06.rar` | `a -v1k` | |
| `rar4-changed.rar` | `a -ts` for `notes.txt`, then `a` for `copy.txt` | the header of `notes.txt` lost the times that its flags still announce |

## RAR 5.0 for Linux

| File | Commands and switches | What is special |
|---|---|---|
| `rar4.rar` | `a -ma4 -r -ol -ow -ts -z` | times, owners, a link, a comment in UTF-16 |
| `rar5-arm.rar` | `a -ma5` | filter for ARM, which RAR 7.00 does not use for this file |

## RAR 7.00 for Linux

| File | Commands and switches | What is special |
|---|---|---|
| `rar5.rar` | `a -r -ol -oh -oi:1 -ow -ts -z` | like `rar4.rar`, with a hard link and a file stored as a copy |
| `rar5-solid.rar` | `a -s -m5 -htb` | BLAKE2sp digests |
| `rar5-password.rar` | `a -ppw`, then `a -ppw -htb` for `sound.bin` | checksums that depend on the password |
| `rar5-solid-password.rar` | `a -ppw -s` | |
| `rar5-hidden.part01.rar` to `.part05.rar` | `a -hppw -s -v1500b` | encrypted headers |
| `rar5-volumes.part01.rar` to `.part06.rar` | `a -v1k` | |
| `rar5-stdin.part1.rar`, `.part2.rar` | `a -v1500b -sinotes.txt < notes.txt` | the size is only known in the last volume |
| `rar5-stored.rar` | `a -m0 -rr1% -k` | recovery record, locked |
| `rar5-versions.rar` | `a -ver -ep`, twice | two versions of a file |

## Made by hand

`rar7.rar` was written bit by bit with a Python script. RAR uses the method of RAR
7 only for dictionaries of more than 4 GiB. RAR 7.21 for Linux finds the archive
to be intact, and finds an error if the same data has the tables of RAR 5.
