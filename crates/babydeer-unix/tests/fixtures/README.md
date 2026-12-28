# Files made by other programs

All names, owners and contents are invented.

`hello.lz` is `hello` with a line feed, packed with `lzip -9` of plzip 1.11.

## tar

Made with GNU tar 1.35 and packed with `gzip -9n`. The options `--owner=alice:1001
--group=staff:50 --sort=name -b1` were always given.

| File | Content | Options |
|---|---|---|
| `oldgnu.tar.gz` | A folder `.` with everything below, a pipe and a file of 786,432 bytes with six parts of 4096 bytes in it | `--format=oldgnu -S` |
| `gnupax.tar.gz` | The same without `.`, times with fractions, and a label | `--format=posix -S --label='Volume 1' --pax-option=delete=atime,delete=ctime` |
| `v7.tar.gz` | Some of the files | `--format=v7` |
| `incremental.tar.gz` | A folder with the list of its files as its content | `--format=gnu --listed-incremental=...` |
| `cp949.tar.gz` | Names in the code page 949 | `--format=gnu` |
| `xattr.tar.gz` | A file with the attribute `user.note`, which contains a zero | `--format=posix --xattrs --xattrs-include='user.*' --pax-option=delete=atime,delete=ctime` |
| `vol2.tar.gz` | The second of three volumes, which begins within a file | `--format=gnu -M -L 5` |

## cpio, deb and rpm

All of these contain the same files: `usr/bin/hello` with a symbolic link to
`usr/share/doc/readme`, which has two more names, an empty file with two names, a pipe, an
empty folder and `usr/share/한글/파일`. Everything was last changed on 2001-02-03 at 04:05:06
UTC.

| File | Made with |
|---|---|
| `cpio/newc.cpio`, `crc.cpio`, `odc.cpio`, `bin.cpio` | GNU cpio 2.13.90, `cpio -o -H <name> --reproducible --owner=1001:50` with names from `find . \| LC_ALL=C sort` |
| `cpio/bsd-newc.cpio` | bsdcpio 3.7.2, `bsdcpio -o -H newc -R 1001:50` |
| `deb/xz.deb`, `gzip.deb`, `zstd.deb` | dpkg-deb 1.21.23, `dpkg-deb -Z<name> --root-owner-group --build`, with a `control` file and a script |
| `deb/sample.ipk` | The members of `gzip.deb` in the order of OpenWrt, packed with GNU tar and gzip |
| `rpm/zstd.rpm`, `lzma.rpm` | rpmbuild 4.16.1.3 with `_binary_payload` set to `w3.zstdio` and `w2.lzdio`. Use `%attr(0755,alice,staff) /usr/bin/hello` to preserve its mode. One file is listed with `%ghost` |

`rpm/v6-hardlinks.rpm` is `rpm-hardlinks-1.0-1.noarch.rpm` from the tests of the crate
[rpm](https://github.com/rpm-rs/rpm) 0.30.2, licensed under MIT or Apache-2.0. It has version
6 of the format.

## ar

Four small files, two of them with names that do not fit into the header. `gnu.a` was made with
`ar rcD` of GNU binutils 2.35.2, `bsd.a` with `bsdtar --format=arbsd` 3.7.2.
