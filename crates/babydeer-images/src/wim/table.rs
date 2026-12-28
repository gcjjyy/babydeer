//! The header of an image file, and the table of its resources.

use std::{collections::HashMap, sync::Arc};

use babydeer_core::{
    Ctx, Error, Result,
    source::{SharedSource, SourceExt},
};

use super::resource::{Method, Resource, SolidResource};
use crate::fields::Fields;

pub(super) const MAGICS: [&[u8; 8]; 2] = [b"MSWIM\0\0\0", b"WLPWM\0\0\0"];
const HEADER_LEN: usize = 208;
const ENTRY_LEN: usize = 50;

/// Flags of a resource.
const FILES_OF_IMAGE: u8 = 0x02;
const COMPRESSED: u8 = 0x04;
const SOLID: u8 = 0x10;

/// The size that solid resources claim to have.
const IS_SOLID_RESOURCE: u64 = 1 << 32;

pub(super) type Hash = [u8; 20];

/// A resource as it is described in the file.
#[derive(Debug, Clone, Copy)]
struct Place {
    len: u64,
    flags: u8,
    at: u64,
    size: u64,
}

impl Place {
    fn new(data: &[u8]) -> Self {
        let first = data.u64_le(0);
        Place {
            len: first & 0x00ff_ffff_ffff_ffff,
            flags: (first >> 56) as u8,
            at: data.u64_le(8),
            size: data.u64_le(16),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Header {
    pub version: u32,
    pub method: Method,
    /// Length of the chunks.
    chunk_len: u32,
    pub guid: [u8; 16],
    pub part: u16,
    pub parts: u16,
    is_pipable: bool,
    table: Place,
    text: Place,
}

impl Header {
    pub fn read(source: &SharedSource) -> Result<Self> {
        let mut data = source.read_vec_at(0, HEADER_LEN)?;
        let is_pipable = data.starts_with(MAGICS[1]);
        if is_pipable {
            let end = source.size() - HEADER_LEN as u64;
            data = source.read_vec_at(end, HEADER_LEN)?;
        }
        if !MAGICS.iter().any(|magic| data.starts_with(&magic[..])) {
            return Err(match is_pipable {
                true => Error::truncated("the image has no second header at its end"),
                false => Error::corrupt("this is not a Windows image"),
            });
        }
        let version = data.u32_le(12);
        if !matches!(version, 0x10d00 | 0xe00) {
            return Err(Error::unsupported_format(format!(
                "Windows images of version {}.{} are not supported",
                version >> 16,
                version >> 8 & 0xff
            )));
        }
        let flags = data.u32_le(16);
        let method = match flags {
            _ if flags & 0x4_0000 != 0 => Method::Lzx,
            _ if flags & 0x8_0000 != 0 => Method::Lzms,
            _ if flags & 0x22_0000 != 0 => Method::Xpress,
            _ => Method::Store,
        };
        Ok(Header {
            version,
            method,
            chunk_len: data.u32_le(20),
            guid: data.array(24),
            part: data.u16_le(40),
            parts: data.u16_le(42),
            is_pipable,
            table: Place::new(data.part(48, 24)),
            text: Place::new(data.part(72, 24)),
        })
    }

    fn resource(&self, source: &SharedSource, place: Place) -> Resource {
        let method = match place.flags & COMPRESSED != 0 {
            true => self.method,
            false => Method::Store,
        };
        Resource {
            source: Arc::clone(source),
            at: place.at,
            len: place.len,
            size: place.size,
            method,
            chunk_len: self.chunk_len,
            is_pipable: self.is_pipable,
        }
    }

    /// The description of the images in XML.
    pub fn text(&self, source: &SharedSource, ctx: &Ctx) -> Result<Vec<u8>> {
        self.resource(source, self.text).read(ctx)
    }
}

/// Where the content of a file is.
#[derive(Debug, Clone, Copy)]
pub(super) enum Blob {
    /// The resource with this number.
    Alone(usize),
    /// Position in the data of the group with this number.
    Solid { group: usize, at: u64, size: u64 },
}

/// Solid resources whose data belongs together.
#[derive(Debug, Default)]
pub(super) struct Group {
    /// Where each one begins in the data of all.
    pub resources: Vec<(u64, SolidResource)>,
    size: u64,
}

/// All resources of an image file, or of several.
#[derive(Debug, Default)]
pub(super) struct Resources {
    pub alone: Vec<Resource>,
    pub groups: Vec<Group>,
    pub blobs: HashMap<Hash, Blob>,
    /// The resources with the files of each image.
    pub images: Vec<Resource>,
    /// Something was left out.
    pub damaged: bool,
}

impl Resources {
    /// Add those of another part.
    pub fn add(
        &mut self,
        header: &Header,
        source: &SharedSource,
        lenient: bool,
        ctx: &Ctx,
    ) -> Result<()> {
        let table = header.resource(source, header.table).read(ctx)?;
        // Some resources are read when the image is opened. As they do not overlap, this takes no
        // longer than reading the file, whatever the table says.
        let mut left = source.size();
        let mut claim = |len: u64| {
            let rest = left.checked_sub(len);
            left = rest.ok_or_else(|| Error::corrupt("resources of the image overlap"))?;
            Ok(())
        };
        // Solid resources and their files stand together, with nothing in between.
        let mut group: Option<usize> = None;
        for (count, entry) in table.as_chunks::<ENTRY_LEN>().0.iter().enumerate() {
            if count % 4096 == 0 {
                ctx.check_cancelled()?;
                ctx.limits().check_entries(count as u64)?;
            }
            let place = Place::new(&entry[..24]);
            let hash = entry.array(30);
            if place.flags & SOLID == 0 {
                group = None;
                let resource = header.resource(source, place);
                if place.flags & FILES_OF_IMAGE != 0 {
                    match claim(place.len) {
                        Err(_) if lenient => self.damaged = true,
                        result => {
                            result?;
                            self.images.push(resource);
                        }
                    }
                } else {
                    self.blobs.insert(hash, Blob::Alone(self.alone.len()));
                    self.alone.push(resource);
                }
                continue;
            }
            let number = *group.get_or_insert_with(|| {
                self.groups.push(Group::default());
                self.groups.len() - 1
            });
            let group = &mut self.groups[number];
            if place.size == IS_SOLID_RESOURCE {
                let resource = claim(place.len)
                    .and_then(|()| SolidResource::read(source, place.at, place.len, ctx));
                match resource {
                    Ok(resource) => {
                        let start = group.size;
                        group.size = start.saturating_add(resource.size);
                        group.resources.push((start, resource));
                    }
                    // All positions behind it would be wrong.
                    Err(e) if lenient && !e.is_fatal() => {
                        group.size = u64::MAX;
                        self.damaged = true;
                    }
                    Err(e) => return Err(e),
                }
            } else {
                let (at, size) = (place.at, place.len);
                let blob = Blob::Solid {
                    group: number,
                    at,
                    size,
                };
                self.blobs.insert(hash, blob);
            }
        }
        Ok(())
    }
}
