# HA archives

Baby Deer lists and extracts HA files stored with CPY, ASC or HSC. It checks the
uncompressed size and CRC-32 of each regular file. Directory records, Unix permissions
and DOS attributes are recognized. Unknown methods and special files are listed with
an error on extraction.

An archive begins with `HA` and a little-endian 16-bit member count. A member starts
with a byte combining version and method, then four 32-bit values for packed size,
original size, CRC-32 and Unix modification time. Two zero-terminated strings hold the
path and filename. Path components are separated by `FF`. A one-byte length and the
corresponding machine-specific data precede the packed content.

Headers may occupy up to 4096 bytes. Since there is no signature or checksum marking
each header, recovery keeps readable members up to the first incomplete header.

ASC uses LZ77 with a 31,200-byte history. HSC uses prediction by partial matching
with up to four preceding bytes and 10,000 contexts. Both methods stream decoded
data in bounded chunks.

## Sources

- [HA 0.999p archives from Linux and DOS](../../crates/babydeer-legacy/tests/fixtures/ha/README.md).
- [unarc-rs 0.7.2](https://github.com/mkrueger/unarc-rs), MIT, for the coding models.
