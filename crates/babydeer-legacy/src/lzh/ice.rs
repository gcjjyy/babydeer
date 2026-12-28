//! ICE by M. Lamanuzzi (1995): a single file without a name.
//!
//! The file starts with the unpacked size as a 32-bit number. The rest is data
//! packed with the method `-lh1-`. As there is no signature and no checksum, a file
//! is only accepted if the data can be unpacked and ends where the file ends.
//!
//! Known from a sample; the program is no longer to be found.

use std::io::{self, Read};

use babydeer_codecs::lzh::{Decoder, Method};
use babydeer_core::{
    ctx::Ctx,
    entry::{ArchiveInfo, Entry},
    error::Result,
    format::Input,
    reader::{ArchiveReader, EntrySink, Selection, deliver},
    source::{SharedSource, SourceExt},
};

/// Larger ones would take long to check, and disks were small in 1995.
const MAX_SIZE: u32 = 256 << 20;

#[derive(Debug, Clone)]
pub(super) struct IceReader {
    source: SharedSource,
    info: ArchiveInfo,
    entries: Vec<Entry>,
}

pub(super) fn open(input: &Input, ctx: &Ctx) -> Result<Option<IceReader>> {
    let source = &input.source;
    let mut size = [0; 4];
    if source.read_exact_at(0, &mut size).is_err() {
        return Ok(None);
    }
    let size = u32::from_le_bytes(size);
    if size > MAX_SIZE || !is_complete(source, size.into(), ctx)? {
        return Ok(None);
    }
    let stem = match input.name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => "unnamed",
    };
    let entry = Entry {
        path: stem.to_owned(),
        size: Some(size.into()),
        packed_size: Some(source.size() - 4),
        method: Some("LH1".into()),
        ..Default::default()
    };
    Ok(Some(IceReader {
        source: source.clone(),
        info: ArchiveInfo {
            variant: Some("ICE".into()),
            ..Default::default()
        },
        entries: vec![entry],
    }))
}

fn decoder(source: &SharedSource, size: u64) -> Decoder<impl Read + use<>> {
    Decoder::new(Method::Lh1, source.cursor_at(4, u64::MAX), size)
}

/// Whether the data ends at the same place as the file.
fn is_complete(source: &SharedSource, size: u64, ctx: &Ctx) -> Result<bool> {
    let mut decoder = decoder(source, size);
    let mut buf = vec![0; 64 * 1024];
    let mut left = size;
    while left > 0 {
        ctx.check_cancelled()?;
        match decoder.read(&mut buf) {
            Ok(0) => return Ok(false),
            Ok(n) => left -= n as u64,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Ok(false),
        }
    }
    // One byte more would not be unusual for a bit stream.
    Ok(size > 0 && decoder.unused_input()? <= 1)
}

impl ArchiveReader for IceReader {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        ctx.check_cancelled()?;
        for entry in self.entries.iter().filter(|e| selection.contains(e.index)) {
            let size = entry.size.unwrap_or_default();
            deliver(sink, entry, Ok(Box::new(decoder(&self.source, size))))?;
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(self.clone()))
    }
}
