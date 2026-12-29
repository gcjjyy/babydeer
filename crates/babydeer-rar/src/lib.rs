//! RAR, read only: the way it compresses is proprietary, and its author does not
//! want other programs to create such archives.
//!
//! | Archives of | Headers | Compression | Encryption |
//! |---|---|---|---|
//! | RAR 1.3 (DOS 1.402) | `early` | `unpack::lz15` | `crypto::rar1` |
//! | RAR 1.5 | `header4` | `unpack::lz15` | `crypto::rar1` |
//! | RAR 2.0 to 2.9 | `header4` | `unpack::lz20` | `crypto::rar20` |
//! | RAR 3 and 4 | `header4` | `unpack::lz29`, `unpack::ppmd`, `unpack::programs` | `crypto` |
//! | RAR 5 to 7 | `header5` | `unpack::lz50` | `crypto` |
//!
//! # How it works
//!
//! `reader::open` lets `early`, `header4` or `header5` read the volume headers.
//! `volume` supplies the names. `archive` puts together what the headers
//! say: entries for the engine, and for each of them a `Member` that tells where
//! the parts of the packed data are, how it was made and which checksums it has.
//!
//! To read an entry, `packed` joins its parts and `crypto` decrypts them. The
//! decoders in `unpack` write to a common window, and filters are applied to what
//! leaves it. Whatever an archive has in the way of checksums is compared: of
//! headers, of the parts in every volume and of the content.
//!
//! In a solid archive a file continues with the window and the tables of the one
//! before it. Such files form a chain, and all of them up to the desired one have
//! to be unpacked. A reader knows how far it has come, so that reading in order
//! unpacks everything once. Several readers can work on different chains.
//!
//! RAR 5 stores a password check. For RAR 1 through 4, the reader unpacks a small
//! member to check the supplied password. RAR 1 and 2 use the password bytes
//! in the original code page.
//!
//! If damage is to be tolerated, the search for a sound header goes on behind a
//! broken one and in the volumes after a missing one. Of a file that is not
//! complete, everything in front of the gap can be read.
//!
//! Not everything in an archive is of use here. NTFS streams are skipped with a
//! warning; access control lists, authenticity information and the second list
//! of files for quick opening are skipped silently.
//!
//! # Repair
//!
//! In salvage mode `recovery` can replace one damaged sector per parity group
//! using RAR 2 `Protect!` and RAR 3/4 stored `Protect+` records. This requires
//! readable data, an intact recovery header and enough scratch memory. The
//! original archive is never changed. The repair budget is at most 64 MiB
//! across all volumes, with 2 KiB accounted per 512-byte replacement.
//!
//! For RAR 5 a single data sector with one recovery sector can also rescue
//! stored, unencrypted members. This needs an intact original header with
//! CRC-32 or BLAKE2sp and a recovery record no larger than 128 KiB.
//! Larger Reed-Solomon records, encrypted recovery headers and separate
//! `.rev` volumes are not handled.
//!
//! # Where the facts come from
//!
//! Every module names its sources. These are
//!
//! * the descriptions of the headers by RARLAB: <https://www.rarlab.com/technote.htm>
//!   for RAR 5 and the file `technote.txt` that came with RAR 3.0 and 4.2 for Linux,
//! * [rardecode] 2.4.6, Copyright (c) 2015 Nicholas Waples, BSD-2-Clause,
//! * the RAR 5 reader of [libarchive] 3.8.12, Copyright (c) 2018 Grzegorz Antoniak,
//!   BSD-2-Clause,
//! * format facts for RAR 1 compression and RAR 1 and 2 encryption from the
//!   independent reader [XADMaster] (LGPL-2.1-or-later),
//! * [ppmd-rust], CC0-1.0 or MIT-0, a port of `Ppmd7.c`, which is in the public
//!   domain,
//! * experiments with RAR 2.5 to 7.21, whose programs were only run and never taken
//!   apart.
//!
//! The licence of the source code of UnRAR does not allow to use it freely. Neither
//! it nor anything derived from it, like the RAR support of 7-Zip, was looked at.
//!
//! [rardecode]: https://github.com/nwaples/rardecode
//! [libarchive]: https://github.com/libarchive/libarchive
//! [XADMaster]: https://github.com/MacPaw/XADMaster/tree/1da801bff196f70c1abab41d49580a56c9af2e8d
//! [ppmd-rust]: https://github.com/hasenbanck/ppmd-rust

mod archive;
mod blake2sp;
mod crypto;
mod early;
mod fields;
mod handler;
mod header4;
mod header5;
mod headers;
mod packed;
mod reader;
mod recovery;
mod unpack;
mod volume;

use std::sync::Arc;

use babydeer_core::format::FormatHandler;

/// How every RAR file since version 1.5 begins.
pub(crate) const MAGIC: &[u8] = b"Rar!\x1a\x07";

pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![Arc::new(handler::RarHandler)]
}
