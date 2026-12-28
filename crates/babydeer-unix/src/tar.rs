//! tar, alone and inside of compressed streams.
//!
//! An archive is a sequence of blocks of 512 bytes. A [header](header) describes an entry,
//! and the blocks behind it hold its content, filled up with zeros. Two blocks of zeros
//! end the archive; usually more follow, because tapes had blocks of 10 KB. There is no
//! index, so the headers have to be visited one by one.
//!
//! Over the decades names became longer and files larger than the header allows. Two
//! ways around that exist, both of which put an entry of a special type in front:
//!
//! * GNU tar gives it the type `L` or `K`, with the name or the target of the link as
//!   its content.
//! * PAX gives it the type `x` for one entry, or `g` for all following ones. Its content
//!   are [records](pax) like `path=...`, for any property.
//!
//! [Sparse files](sparse) store only the parts that are not empty, in four different ways.
//!
//! [`scan`] finds the entries, [`read`] says what they are, and [`write`] makes new ones.
//! The latter uses the fields of the header as far as they suffice and PAX records where
//! they do not.

mod header;
mod pax;
mod read;
mod scan;
mod sparse;
mod write;

use crate::sequence::SequenceReader;

pub(crate) use header::is_header;
pub(crate) use scan::Scanner;
pub(crate) use write::{TarOptions, TarWriter};

pub(crate) type TarReader = SequenceReader<Scanner>;

/// Special entries with names and records must not be larger than this.
const MAX_SPECIAL_LEN: u64 = 16 << 20;
