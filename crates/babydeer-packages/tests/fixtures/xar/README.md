# XAR archives

All names and contents are invented.

| File | Content | Made with |
|---|---|---|
| `gzip.xar`, `bzip2.xar`, `lzma.xar`, `xz.xar`, `none.xar` | Folders, a hard link, a symbolic link, an empty file and names with special letters | `bsdtar 3.7.2 --no-xattrs --format=xar --options compression=...` |
| `md5.xar` | The same with another kind of checksums | `--options compression=gzip,checksum=md5,toc-checksum=md5` |
