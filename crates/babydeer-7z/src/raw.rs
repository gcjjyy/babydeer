//! Folders on their way from one archive to another without being unpacked.

use std::sync::Arc;

use babydeer_core::source::{SharedSource, SourceExt};

use crate::header::{Folder, START_LEN, Shape, Streams};

/// The packed data of a folder and how to unpack it.
pub struct RawFolder {
    pub data: SharedSource,
    pub shape: Arc<Shape>,
    pub packed_sizes: Vec<u64>,
    /// Size of what each coder returns.
    pub coder_sizes: Vec<u64>,
    pub crc: Option<u32>,
    /// How many files it contains. They are all handed over, one after the other.
    pub files: usize,
}

impl RawFolder {
    /// `None` if a part of the data is missing.
    pub fn new(source: &SharedSource, streams: &Streams, folder: &Folder) -> Option<Self> {
        let (start, len) = streams.packed_range(folder);
        let start = start.checked_add(START_LEN as u64)?;
        Some(RawFolder {
            data: source.slice(start, len).ok()?,
            shape: Arc::clone(&folder.shape),
            packed_sizes: (0..folder.shape.packed)
                .map(|number| streams.packed_stream(folder, number).1)
                .collect(),
            coder_sizes: streams.coder_sizes(folder).to_vec(),
            crc: folder.crc,
            files: folder.files.len(),
        })
    }
}

/// An entry of another 7z archive.
pub struct RawMember {
    /// The folder with its data, the same one for all files in it.
    pub folder: Option<Arc<RawFolder>>,
    pub size: u64,
    pub crc: Option<u32>,
    pub attributes: Option<u32>,
    pub is_folder: bool,
    pub anti: bool,
}
