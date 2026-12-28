# CDSpace LCD

Baby Deer reads uncompressed, single-track data images made by the ISO to LCD converter
of CDSpace 5.0. It identifies the signature without relying on the filename extension.
It then reads ISO 9660, Joliet, Rock Ridge and UDF through the same code used for
plain optical images.

The following layout was observed by converting two generated ISO images with 73 and
146 sectors. The [test fixture](../../crates/babydeer-images/tests/fixtures/README.md)
contains the smaller image. The numbers below are little-endian.

| Offset | Field |
|---|---|
| `0x30` | Version 0x0210 |
| `0x934` | First track offset, 4096 bytes |
| `0x93c`, `0x948` | Sector count |
| `0x940`, `0x950` | Data bytes per sector, 2048 |
| `0x1000` | Start of the sector records |

Each stored sector has a one-byte `S` tag followed by the 2048 bytes from the original
ISO. The reader validates those tags when accessing sectors. Compressed sectors,
audio tracks, multisession images and other LCD layouts are unsupported.
