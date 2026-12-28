# Images made by other programs

Unless there is another source, all names and contents are invented. The files are packed with `gzip -9n`.

| File | Content | Made with |
|---|---|---|
| `rock-ridge.iso.gz` | Ten levels of folders, a long name, Korean names, a hard link and symbolic links. The field with the target of `long-link` is damaged: genisoimage does not divide long ones correctly | `genisoimage 1.1.11 -no-pad -R -J -V 'Holiday 2024'` |
| `cdspace.lcd.gz` | The same `rock-ridge.iso`, title label changed to `Example` | CDSpace 5.0 ISO LCD Converter by Space International, ISO to LCD |
| `links.iso.gz` | Symbolic links, one of them with a target of 425 characters | `xorrisofs 1.5.6 -no-pad -R` |
| `udf-bridge.iso.gz` | The same files without what needs Rock Ridge | `genisoimage 1.1.11 -no-pad -udf -allow-limited-size -V 'Holiday 2024'` |
| `korean.iso.gz` | Names in the code page 949 | `genisoimage 1.1.11 -no-pad -iso-level 4 -input-charset iso8859-1` |
| `zisofs.iso.gz` | A compressed file | `xorriso 1.5.6 -padding 0 -zisofs level=9:block_size=32k -set_filter_r --zisofs /` |
| `boot.iso.gz` | A boot image of 2048 bytes | `xorrisofs 1.5.6 -no-pad -R -b bios.img -no-emul-boot -boot-load-size 4` |
| `sessions.iso.gz` | Two sessions with one file each | `xorriso 1.5.6 -padding 0 -map ... -commit -map ... -commit` |
| `write-once.udf.gz` | An empty disc with a virtual partition | `mkudffs 2.3 --media-type=cdr --udfrev=0x0201 --label=Write-once` |
| `rewritable.udf.gz` | An empty disc with a sparable partition | `mkudffs 2.3 --media-type=cdrw --udfrev=0x0201 --label=Rewritable` |
| `floppy.img.gz` | FAT12 with long names, a deleted file and a file in two pieces | `mkfs.fat 4.2 -C -F 12 -n CAMERA` and mtools 4.0 |
| `fixed.vhd.gz`, `dynamic.vhd.gz` | The same `floppy.img` as a virtual disk | QEMU 10.1.0, `qemu-img convert -f raw -O vpc -o subformat=fixed,force_size=on floppy.img fixed.vhd`, and again with `dynamic` |
| `exfat.img.gz` | exFAT, written by macOS | `exfat_partition.img` of [hadris-fat](https://crates.io/crates/hadris-fat) 2.5.0, MIT licence |
| `hfs-plus.img.gz` | HFS+ with 97 files, cut out of a hybrid disc. One folder is named so that the tests can turn it into the one for hard links | `xorrisofs 1.5.6 -no-pad -hfsplus -V Apple` |
| `hfs.img.gz` | Classic HFS with 62 files | `hformat` and `hcopy` of hfsutils |
| `apfs.img.gz` | APFS, written by macOS, with a compressed file, a hole and a symbolic link. Blocks that are not in use have been filled with zeros | `apfs_content.bin` of [newtua-apfs](https://github.com/new-the-unarchiver/newtua-apfs) 0.2.0, Apache 2.0 licence |
| `apfs-compressed.img.gz` | The same with small compressed files | `apfs_decmpfs.bin` from there |
| `hfs-compressed.img.gz` | HFS+, written by macOS, with the same file compressed and as it is. Blocks that are not in use have been filled with zeros | `hfs_decmpfs_volume.bin` of [newtua-hfsplus](https://github.com/new-the-unarchiver/newtua-hfsplus) 0.3.0, Apache 2.0 licence |
| `adc.dmg.gz`, `zlib.dmg.gz`, `bzip2.dmg.gz`, `lzfse.dmg.gz`, `lzma.dmg.gz` | An empty APFS volume in every compression of disk images | `input_*.dmg` of [dmgwiz](https://github.com/citruz/dmgwiz) 1.1.1, MIT licence |
| `encrypted.dmg.gz` | The same with AES-256, password `test123` | `input_aes256.dmg` from there |
| `deflate.daa.gz`, `lzma.daa.gz`, `encrypted.daa.gz` | `rock-ridge.iso`, compressed. The password of the last one is `test123` | `convert` of PowerISO's free command line program 1.6 for Linux, with `-method normal`, `-method better` and `-setpassword` |

The folder `wim` has images made with wimlib-imagex, which are not packed. All of them have the
same files: text of more than a chunk, a program with many calls, a table, an empty file and
folder, a hard link, and a symbolic link.

| File | Made with |
|---|---|
| `xpress.wim` | `capture src xpress.wim "Bottles" "Ten & more" --compress=XPRESS` |
| `lzx.wim` | `capture src lzx.wim --compress=LZX --unix-data` |
| `lzms.wim` | `capture src lzms.wim --compress=LZMS --pipable` |
| `solid.esd` | `capture src solid.esd --compress=LZMS --solid` |
| `parts.swm`, `parts2.swm` | `lzx.wim` with one more image of the subfolder (`append`), after `split` |

The folder `squashfs` has images made with mksquashfs 4.4-git.1, with 4 KiB blocks (`-nopad -b 4K`). All
have the same files: text, numbers of more than a block, noise, a file with a hole, an empty
one, a Korean name, a hard link, a symbolic link and a device. Except for `plain.sqfs`, they were
made with `-force-uid 1000 -force-gid 70000 -no-xattrs`.

| File | Made with |
|---|---|
| `gzip`, `lzma`, `lzo`, `lz4`, `zstd` | `-comp` and this name |
| `xz` | `-comp xz -Xbcj x86` |
| `plain` | `-noI -noD -noF -no-fragments -no-xattrs` |
