# Sample archives

Made with other programs, so that reading does not depend on what Baby Deer writes.
Where nothing else is said they contain the same text of 3,004 bytes (CRC-32
`86184c6c`), and passwords are `secret`.

| file | made by |
|---|---|
| `infozip.zip` | Info-ZIP Zip 3.0, `zip -X -y -r -z`: folders, a symbolic link, an empty file, permissions, a comment |
| `infozip-extras.zip` | the same with extra fields for times and owners |
| `infozip-stream.zip` | `cat text.txt \| zip - -`: sizes behind the data |
| `infozip-crypt.zip` | `zip -P secret` |
| `7zip-methods.zip` | 7-Zip 26.06, `7z a -tzip -mm=...` once for each method |
| `7zip-crypt.zip` | `7z a -tzip -mem=... -psecret` once for each encryption |
| `7zip-xz.zip` | `7z a -tzip -mm=xz` |
| `python-methods.zip` | `zipfile` of Python 3.9, and a name in decomposed letters as macOS stores it |
| `python-cp949.zip`, `python-cp932.zip` | `zipfile` with `ZipInfo.create_system = 0` for Windows paths and unmarked Korean or Japanese code page names |

The following come from the tests of other projects under the MIT licence:

* `winzip21-94.zipx` and `winzip21-96.zipx` contain synthetic MP3 and JPEG test
  patterns packed with WinZip 21.0.12288, 64-bit, Best method. See
  [unpackio's generation steps and SHA-256 hashes](https://github.com/bwhitn/unpackio/blob/b70a5e23e75c83f045593e2106a26d9f62b2245f/CORPUS.md#L133-L168).
* `packmp3-*.zipx` use the matching
  [unpackio PMP and MP3 pairs](https://github.com/bwhitn/unpackio/blob/b70a5e23e75c83f045593e2106a26d9f62b2245f/CORPUS.md#L196-L232)
  from packMP3 1.0g. Python 3 `struct` wrapped each PMP in a one-entry ZIP
  (method 94, version 20, flags 0, name `expected.mp3`, size and CRC-32 from
  the original MP3). The two mono samples exercise empty Huffman regions.
* `zip_shrink.zip`, `zip_reduce4.zip` and `zip_implode.zip` use the methods of
  PKZIP 1.x. They are from [fstool](https://crates.io/crates/fstool) 0.6.2.
* `winzip-zstd.zipx` was made by WinZip 27 with Zstandard. It is one entry, a source
  file, of an archive from
  [SharpCompress](https://github.com/adamhathcock/sharpcompress).

> MIT License
>
> Copyright (c) 2026 unpackio contributors\
> Copyright (c) 2026 Karpelès Lab Inc. (fstool)\
> Copyright (c) 2014 Adam Hathcock (SharpCompress)
>
> Permission is hereby granted, free of charge, to any person obtaining a copy of this
> software and associated documentation files (the "Software"), to deal in the Software
> without restriction, including without limitation the rights to use, copy, modify,
> merge, publish, distribute, sublicense, and/or sell copies of the Software, and to
> permit persons to whom the Software is furnished to do so, subject to the following
> conditions:
>
> The above copyright notice and this permission notice shall be included in all copies
> or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
> INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
> PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT
> HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF
> CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE
> OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
