//! Disk images of the Mac (`.dmg`, `.sparseimage`) and plain images of whole disks.
//!
//! Like an onion, such a file has several layers, each of which may be missing:
//!
//! 1. [encryption](encrypted) of the whole image,
//! 2. a container that stores the disk in compressed pieces ([`udif`]) or leaves out what
//!    is not in use ([`sparse`]),
//! 3. a [partition table](crate::partitions),
//! 4. file systems, see [`crate::disk`].

mod encrypted;
mod sparse;
mod udif;

use std::sync::Arc;

use babydeer_core::{
    Ctx, Entry, Error, Result,
    entry::ArchiveInfo,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
    source::SourceExt,
};

use crate::{
    disk,
    volume::{Check, Volume},
};

/// Images of disks.
#[derive(Debug)]
pub(crate) struct Disk;

static FORMATS: [FormatInfo; 2] = [
    FormatInfo {
        id: "dmg",
        name: "DMG",
        extensions: &["dmg", "sparseimage"],
        mime_types: &["application/x-apple-diskimage"],
        write: None,
    },
    FormatInfo {
        id: "disk",
        name: "Disk image",
        extensions: &["img", "raw", "dd", "hfs", "apfs"],
        mime_types: &["application/x-raw-disk-image", "application/vnd.efi.img"],
        write: None,
    },
];

const DMG: &FormatInfo = &FORMATS[0];
const DISK: &FormatInfo = &FORMATS[1];

impl FormatHandler for Disk {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        // An image that is not compressed begins like a disk, or even like a disc.
        let is_dmg = probe.starts_with(encrypted::MAGIC)
            || probe.starts_with(sparse::MAGIC)
            || udif::trailer(probe.source).is_ok_and(|trailer| trailer.is_some());
        if is_dmg {
            return Some((DMG, Confidence::CERTAIN));
        }
        let is_named = probe.has_extension(DMG.extensions);
        let format = if is_named { DMG } else { DISK };
        match disk::probe(probe.head, probe.source) {
            Some(confidence) => Some((format, confidence)),
            None => is_named.then_some((DMG, Confidence::NAME_ONLY)),
        }
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let mut image = Arc::clone(&input.source);
        let mut info = ArchiveInfo {
            format: format.id.to_owned(),
            ..ArchiveInfo::default()
        };
        let mut check = None;
        let mut method = None;
        if image.read_up_to_at(0, 8)? == encrypted::MAGIC {
            image = encrypted::open(&input, options)?;
            info.encrypted = true;
            info.names_encrypted = true;
        }
        let is_compressed;
        if let Some(trailer) = udif::trailer(&image)? {
            let udif = udif::open(&image, &trailer, ctx)?;
            image = udif.disk;
            method = udif.variant;
            check = udif.checksum;
            is_compressed = true;
        } else if image.read_up_to_at(0, 8)? == sparse::MAGIC {
            image = sparse::open(&image)?;
            is_compressed = info.encrypted;
        } else {
            is_compressed = info.encrypted;
        }
        let files = disk::read(&image, options.lenient, ctx)?;
        let files = files.ok_or_else(|| match format.id {
            // Whatever else it is, it is not complete.
            "dmg" if method.is_none() && !info.encrypted => {
                Error::truncated("the end of the disk image is missing, or it is something else")
            }
            _ => {
                Error::unsupported_format("there is no file system on the disk that is known here")
            }
        })?;
        info.variant = Some(match method {
            Some(method) => format!("{}, {method}", files.variant),
            None => files.variant,
        });
        info.comment = files.label;
        info.damaged = files.damaged;
        let mut volume = Volume::new(info, files.nodes, options, ctx)?;
        if let Some(method) = method {
            // Files share the pieces of the disk, so nobody knows how long they are in there.
            let stored = |entry: &&mut Entry| entry.method.as_deref() == Some("Store");
            for entry in volume.entries.iter_mut().filter(stored) {
                entry.method = Some(method.to_owned());
                entry.packed_size = None;
            }
        }
        volume.is_packed = is_compressed;
        volume.check = check.map(|checksum| Check::new(move |ctx| checksum.verify(ctx)));
        Ok(volume.into_reader(image))
    }
}
