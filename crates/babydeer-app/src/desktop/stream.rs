//! Hand a large, non-encrypted file to Explorer as a bounded sequential stream.
//! Decode on an independent reader so a slow consumer cannot lock the window.
use super::Desktop;
use crate::kinds::is_program;
use babydeer_core::{
    Ctx, Entry, Error, Result,
    ctx::OutputMeter,
    reader::{Flow, MeteredReader, Selection},
};
use std::{
    io::{self, Cursor, Read},
    sync::mpsc::{Receiver, sync_channel},
    thread,
};

struct Stream {
    blocks: Receiver<Vec<u8>>,
    block: Cursor<Vec<u8>>,
    remaining: u64,
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.remaining == 0 {
            return Ok(0);
        }
        if self.block.position() == self.block.get_ref().len() as u64 {
            self.block = Cursor::new(
                self.blocks
                    .recv()
                    .map_err(|_| io::ErrorKind::UnexpectedEof)?,
            );
        }
        let n = self.block.read(buf)?;
        self.remaining = self
            .remaining
            .checked_sub(n as u64)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(n)
    }
}

impl Desktop {
    /// Resolve the handle on demand and withhold the final block until the
    /// decoder has checked length and checksum. Dropping the receiver stops it.
    pub fn promised_stream(&self, id: u64, file: &Entry) -> Result<Box<dyn Read + Send>> {
        let size = file.size.ok_or_else(Error::cancelled)?;
        let control = self.control();
        let ctx = Ctx::builder()
            .cancel(control.cancel.clone())
            .limits(control.limits)
            .build();
        let (mut reader, packed) =
            self.archive(id)?
                .read(&self.shared.app, &control, |archive| {
                    if file.encrypted
                        || is_program(file)
                        || size == 0
                        || size > i64::MAX as u64
                        || !file.is_file()
                        || archive.origin().is_some()
                        || archive.entries().get(file.index) != Some(file)
                    {
                        return Err(Error::cancelled());
                    }
                    let reader = archive.reader().fork().ok_or_else(Error::cancelled)?;
                    Ok((reader, archive.packed_size()))
                })?;
        let (sender, blocks) = sync_channel(2);
        let index = file.index;
        thread::Builder::new()
            .name("archive-stream".into())
            .spawn(move || {
                let meter = OutputMeter::new(packed);
                let mut last = None;
                let mut read = |entry: &Entry, data: &mut dyn Read| {
                    if entry.index != index {
                        return Err(Error::cancelled());
                    }
                    let mut input = MeteredReader::new(data, &meter, &ctx);
                    let mut remaining = size;
                    while remaining > 0 {
                        let mut block = vec![0; 128 << 10];
                        block.truncate(remaining.min(block.len() as u64) as usize);
                        input.read_exact(&mut block)?;
                        remaining = remaining
                            .checked_sub(block.len() as u64)
                            .ok_or_else(Error::cancelled)?;
                        if remaining == 0 {
                            if input.read(&mut [0])? != 0 {
                                return Err(Error::cancelled());
                            }
                            last = Some(block);
                            break;
                        }
                        sender.send(block).map_err(|_| Error::cancelled())?;
                    }
                    Ok(Flow::Stop)
                };
                if reader
                    .read_entries(&Selection::from_iter([index]), &ctx, &mut read)
                    .is_ok()
                    && let Some(bytes) = last
                {
                    let _ = sender.send(bytes);
                }
            })?;
        Ok(Box::new(Stream {
            blocks,
            block: Cursor::default(),
            remaining: size,
        }))
    }
}
