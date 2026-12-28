# ACE samples

There is no free program that makes ACE archives.

| file | origin |
|------|--------|
| `winace-lz77.ace`, `winace-blocked.ace` | made with WinACE; from the tests of <https://github.com/mkrueger/unarc-rs> (MIT or Apache-2.0), where they are called `license1.ace` and `license2.ace`. They contain the text of the Apache License 2.0. |
| `winace-cp437.ace` | made with WinACE; from <https://github.com/droe/acefile-testdata>, `codepage` |
| `winace-comment.ace` | made with WinACE; from the same place, the first 272 bytes of `blocked_unregistered/winappdbg-winappdbg_v1.6_plain.ace`: a comment and three folders |
| `modes.ace` | made by a script; random data in all modes of ACE 2.0, with copies of data from the files before |
| `encrypted.ace`, `encrypted-korean.ace` | made by a script; passwords `secret` and `암호` (code page 949) |
| `comments.ace` | made by a script; comments of the archive and of a file in code page 949 |
| `volumes.ace`, `volumes.c00`, `volumes.c01` | made by a script; `LICENSE` has the password `secret` |

The script used parts of acefile 0.6.15, <https://github.com/droe/acefile>, in the
opposite direction: whenever its decoder needed bits, they were made up. acefile unpacked
the result. The checksums are of what it found, and it accepts all these archives.
