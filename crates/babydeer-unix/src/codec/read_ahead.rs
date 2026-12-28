//! Unpacking on another thread while the content is being used.

use std::{
    io::{self, Read},
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{Receiver, Sender, SyncSender, channel, sync_channel},
    },
    thread::{Builder, JoinHandle},
};

use babydeer_core::Error;

/// Large enough that handing them over costs nothing, small enough for the cache.
const CHUNK_LEN: usize = 256 << 10;
/// Chunks waiting to be used.
const AHEAD: usize = 8;

pub(super) type Reader = Box<dyn Read + Send>;

/// The content of a reader in chunks.
pub(super) enum Chunks {
    Direct {
        reader: Reader,
        spare: Vec<u8>,
        /// Comes after the data that was read before it.
        error: Option<io::Error>,
    },
    Ahead(Ahead),
}

/// The other end of a thread that reads ahead.
pub(super) struct Ahead {
    ready: Option<Receiver<io::Result<Vec<u8>>>>,
    used: Sender<Vec<u8>>,
    worker: Option<JoinHandle<()>>,
}

impl Chunks {
    /// With `ahead`, a thread of its own does the work. If `lenient`, reading goes on
    /// after errors.
    pub fn new(reader: Reader, ahead: bool, lenient: bool) -> Self {
        // Kept here as well, in case that there is no thread to be had.
        let slot = Arc::new(Mutex::new(Some(reader)));
        let take = |slot: &Mutex<Option<Reader>>| {
            slot.lock().unwrap_or_else(PoisonError::into_inner).take()
        };
        if ahead {
            let (ready_sender, ready) = sync_channel(AHEAD);
            let (used, used_receiver) = channel();
            let theirs = Arc::clone(&slot);
            let worker = Builder::new().spawn(move || {
                if let Some(reader) = take(&theirs) {
                    read_all(reader, &ready_sender, &used_receiver, lenient);
                }
            });
            if let Ok(worker) = worker {
                return Chunks::Ahead(Ahead {
                    ready: Some(ready),
                    used,
                    worker: Some(worker),
                });
            }
        }
        Chunks::Direct {
            reader: take(&slot).unwrap_or_else(|| Box::new(io::empty())),
            spare: Vec::new(),
            error: None,
        }
    }

    /// The next chunk, or `None` at the end.
    pub fn next(&mut self) -> Option<io::Result<Vec<u8>>> {
        match self {
            Chunks::Direct {
                reader,
                spare,
                error,
            } => {
                if let Some(error) = error.take() {
                    return Some(Err(error));
                }
                let mut chunk = std::mem::take(spare);
                *error = fill(reader, &mut chunk).err();
                match chunk.is_empty() {
                    true => error.take().map(Err),
                    false => Some(Ok(chunk)),
                }
            }
            Chunks::Ahead(ahead) => {
                let next = ahead.ready.as_ref()?.recv().ok();
                // A thread that has panicked must not look like the end of the data.
                if next.is_none()
                    && let Some(Err(_)) = ahead.worker.take().map(JoinHandle::join)
                {
                    let error = Error::internal("the data could not be unpacked");
                    return Some(Err(error.into()));
                }
                next
            }
        }
    }

    /// Give back a chunk that is no longer needed.
    pub fn recycle(&mut self, chunk: Vec<u8>) {
        match self {
            Chunks::Direct { spare, .. } => *spare = chunk,
            // It is no loss if nobody wants it any more.
            Chunks::Ahead(ahead) => drop(ahead.used.send(chunk)),
        }
    }
}

impl Drop for Ahead {
    /// Wait for the thread, because it holds the file open.
    fn drop(&mut self) {
        self.ready = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn read_all(
    mut reader: Reader,
    ready: &SyncSender<io::Result<Vec<u8>>>,
    used: &Receiver<Vec<u8>>,
    lenient: bool,
) {
    loop {
        let mut chunk = used.try_recv().unwrap_or_default();
        let result = fill(&mut reader, &mut chunk);
        let is_at_end = result.is_ok() && chunk.len() < CHUNK_LEN;
        if !chunk.is_empty() && ready.send(Ok(chunk)).is_err() {
            return;
        }
        if let Err(e) = result
            && (ready.send(Err(e)).is_err() || !lenient)
        {
            return;
        }
        if is_at_end {
            return;
        }
    }
}

/// Fill a chunk with as much as there is before the end or an error.
fn fill(reader: &mut Reader, chunk: &mut Vec<u8>) -> io::Result<()> {
    chunk.resize(CHUNK_LEN, 0);
    let mut len = 0;
    let mut result = Ok(());
    while len < CHUNK_LEN {
        match reader.read(&mut chunk[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    chunk.truncate(len);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Yields some data, then gives up in one way or the other.
    struct Failing(bool);

    impl Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, false) {
                buf[..3].fill(b'x');
                return Ok(3);
            }
            panic!("a bug in a library");
        }
    }

    #[test]
    fn a_bug_does_not_look_like_the_end() {
        let mut chunks = Chunks::new(Box::new(Failing(true)), true, false);
        assert!(chunks.next().unwrap().is_err());
        let mut chunks = Chunks::new(Box::new(&b"xxx"[..]), true, false);
        assert_eq!(chunks.next().unwrap().unwrap(), b"xxx");
        assert!(chunks.next().is_none() && chunks.next().is_none());
    }
}
