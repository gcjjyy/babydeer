# Virtual Hard Disk (VHD)

Baby Deer reads fixed and dynamically expanding VHD images. It identifies the footer by
`conectix` even when the filename has no extension. A fixed disk is a contiguous byte
range. A dynamic disk uses big-endian sector numbers in a block allocation table.
Baby Deer reads allocated blocks on demand, skips each block's sector bitmap, and returns
zeros for unallocated blocks. It never materializes the entire virtual disk in memory.

The disk reader opens recognized partitions and file systems, including FAT and exFAT.
It exposes unknown partitions as `.img` files and an unrecognized whole disk as
`disk.img`. That file can be as large as the virtual disk, even for a small VHD.

Baby Deer checks footer and dynamic header checksums, rejects overlapping allocations and
blocks outside the image, and caps the disk at 2 TiB and the table at 4,194,304 slots.
Recovery can use a valid leading footer of a dynamic disk when the final copy is
missing or damaged. VHD does not checksum each data block.

Differencing disks require an external parent. Baby Deer rejects them and never opens
paths from parent locators. VHDX is a separate format.

## Sources

- Microsoft's [Virtual Hard Disk Image Format Specification](https://www.microsoft.com/en-us/download/details.aspx?id=23850).
- [Images generated with QEMU](../../crates/babydeer-images/tests/fixtures/README.md).
