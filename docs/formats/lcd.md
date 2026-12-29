# CDSpace LCD

Baby Deer reads tagged, uncompressed sectors from CDSpace LCD version `0x0210`.
It identifies the signature without relying on the filename extension. Data tracks
use the same ISO 9660, Joliet, Rock Ridge and UDF readers as other optical images.

## What has been verified

The CDSpace 5.0 ISO to LCD converter produced single-track images of 73 and 146
sectors. The [test fixture](../../crates/babydeer-images/tests/fixtures/README.md)
contains the smaller image. The [tests](../../crates/babydeer-images/tests/discs.rs)
extend its header with standard CD track descriptors and new sector records to
exercise raw data, mixed data and audio, and a separate audio session. These
extensions have only been tested with generated images. The older
[Space International converter](https://macsplex.com/wsystemadmin/7177) reproduced
the input ISO from the first data track of the generated mixed image. That
conversion does not verify the layout of the audio track.

## Layout

| Offset | Field |
|---|---|
| `0x30` | Version, little-endian 16-bit integer |
| `0x98` | MMC full table of contents, beginning with a big-endian length and the first and last session numbers |
| `0x9c` | 11-byte track descriptors, up to 200 slots |
| `0x934` | 16-byte track records, one per track and one for the end |
| `0x1000` | Start of the sector records |

The [MMC descriptors](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntddcdrm/ns-ntddcdrm-_cdrom_toc_full_toc_data_block)
give the session, control flags and track number. As in [ECMA-395, section 5](https://dev.ecma-international.org/wp-content/uploads/ECMA-395_1st_edition_december_2010.pdf#page=69),
points A0, A1 and A2 identify the first track, last track and lead-out of a session.
Positions here use binary minutes, seconds and frames, with 75 frames per second
and a 150-frame lead-in.

The four little-endian 32-bit integers in each track record give the byte offset
excluding sector tags, starting sector, sector count and sector size. The last
record has a count of zero. The reader cross-checks these fields against the
table of contents. Each stored sector starts with an `S` tag, checked on access.
A data sector holds 2048 user bytes or a 2352-byte raw CD sector with sync.
An audio sector holds 2352 bytes of PCM.

## Audio companions

[CDSpace Power+](https://kbench.com/?page=1&q=node%2F8283) also offered separate
WAV files. Baby Deer uses a CUE sheet to identify those files explicitly. For
example, an LCD data track and a 44.1 kHz, 16-bit stereo PCM recording can share
a folder with this `Mix.cue` file.

```text
FILE "Mix.lcd" BINARY
  TRACK 01 MODE1/2048
    INDEX 01 00:00:00
FILE "Songs.wav" WAVE
  TRACK 02 AUDIO
    INDEX 01 00:00:00
```

Open either `Mix.cue` or `Mix.lcd`. The PCM must occupy whole CD sectors.
The original WAV file may hold extra metadata, so it is kept out of the archive
volume list. A matching filename alone does not associate a WAV file with an LCD.

Compressed LCD records and other layouts remain unsupported. The
[CDSpace 5.0 trial](https://kbench.com/software/?q=node%2F28929) documents
compression in its user guide but requires a virtual CD-ROM driver to create
those images. A sample from that writer is still needed to verify the encoding.
