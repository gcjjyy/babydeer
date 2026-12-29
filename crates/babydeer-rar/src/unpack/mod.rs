//! Unpacking.
//!
//! All algorithms write to a common [`window`], because the files of a solid
//! chain see the data of the ones before. What is new in the window goes through
//! the [`output`] stage, where filters are applied, to the reader.

mod bits;
mod filters;
mod huffman;
mod lz15;
mod lz20;
mod lz29;
mod lz50;
mod output;
mod ppmd;
mod programs;
mod vm;
mod window;

use babydeer_core::{Ctx, Error, Result};

use self::{
    bits::BitInput, lz15::Lz15, lz20::Lz20, lz29::Lz29, lz50::Lz50, output::Output, window::Window,
};
use crate::{archive::Codec, packed::Packed};

/// What there is to know about a file before it is unpacked.
pub(crate) struct Job {
    pub packed: Packed,
    pub codec: Codec,
    /// How far the files of the chain look back.
    pub window: u64,
    /// The file continues where the last one has ended.
    pub solid: bool,
    pub size: Option<u64>,
    pub packed_size: u64,
}

enum State {
    Running,
    Ended,
    Failed(Error),
}

pub(crate) fn too_short() -> Error {
    Error::truncated("the file is shorter than its size")
}

/// Unpacks the files of a chain one after the other.
pub(crate) struct Unpacker {
    input: BitInput,
    output: Output,
    rar15: Option<Box<Lz15>>,
    rar20: Option<Box<Lz20>>,
    rar29: Option<Box<Lz29>>,
    rar50: Option<Box<Lz50>>,
    codec: Codec,
    size: Option<u64>,
    state: State,
    /// The window belongs to a chain whose first file could be started.
    has_begun: bool,
    /// How much of the window may still be cleared because of missing data. It
    /// grows with the packed data, so that a small archive with many broken
    /// files does not take hours.
    clearable: u64,
}

impl Unpacker {
    /// Bytes to decode before passing them on.
    const RUN: usize = 1 << 17;

    pub fn new() -> Self {
        Unpacker {
            input: BitInput::new(),
            output: Output::default(),
            rar15: None,
            rar20: None,
            rar29: None,
            rar50: None,
            codec: Codec::Rar50,
            size: None,
            state: State::Ended,
            has_begun: false,
            clearable: 1 << 30,
        }
    }

    /// Begin with a file.
    pub fn start(&mut self, job: Job, ctx: &Ctx) -> Result<()> {
        // Should this fail, nothing is left to do for the file before either.
        self.state = State::Ended;
        self.size = None;
        self.has_begun &= job.solid;
        if let Codec::Unknown(version) = job.codec {
            return Err(Error::unsupported_method(format!(
                "the compression method of version {version} is not supported"
            )));
        }
        if job.codec == Codec::Rar15 && job.size.is_none() {
            return Err(Error::corrupt("a RAR 1.5 member lacks its size"));
        }
        if !job.solid {
            let memory = Window::memory(job.window);
            ctx.limits().check_decoder_memory(memory)?;
            let window = usize::try_from(memory).unwrap_or(usize::MAX);
            self.output.window.reset(window)?;
            self.has_begun = true;
        }
        if !self.has_begun {
            return Err(Error::corrupt(
                "the files that this one depends on are not available",
            ));
        }
        self.output.start();
        match job.codec {
            Codec::Rar15 => {
                if !job.solid || self.codec != Codec::Rar15 {
                    self.rar15 = None;
                }
                self.rar15.get_or_insert_with(Lz15::new).next_member();
            }
            Codec::Rar20 => self.rar20.get_or_insert_with(Lz20::new).start(job.solid),
            Codec::Rar29 => self.rar29.get_or_insert_with(Lz29::new).start(job.solid),
            codec => self
                .rar50
                .get_or_insert_with(Lz50::new)
                .start(job.solid, codec == Codec::Rar70),
        }
        /// Hardly any data is compressed better than this.
        const CLEARABLE_PER_BYTE: u64 = 1000;
        self.clearable = job
            .packed_size
            .saturating_mul(CLEARABLE_PER_BYTE)
            .saturating_add(self.clearable);
        self.codec = job.codec;
        self.size = job.size;
        self.input.start(job.packed);
        self.state = State::Running;
        Ok(())
    }

    /// Unpacked data; no more than the size of the file if that is known.
    pub fn read(&mut self, buf: &mut [u8], ctx: &Ctx) -> Result<usize> {
        loop {
            let n = self.output.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            if matches!(self.state, State::Running) {
                self.decode(ctx)?;
                continue;
            }
            self.output.end();
            let n = self.output.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            return match &self.state {
                State::Failed(error) => Err(error.clone()),
                _ => Ok(0),
            };
        }
    }

    /// The first volume found to be damaged so far, or why the packed data could
    /// not be read to its end.
    pub fn damage(&self) -> Option<&Error> {
        let volume = self.input.source()?.damage();
        volume.or(self.input.error())
    }

    /// Why the file could not be unpacked, as far as that is known.
    pub fn failure(&self) -> Option<&Error> {
        match &self.state {
            State::Failed(error) => self.damage().or(Some(error)),
            _ => self.damage(),
        }
    }

    /// Decode what is left of the file, because the next one depends on it.
    pub fn finish(&mut self, ctx: &Ctx) -> Result<()> {
        self.output.discard();
        while matches!(self.state, State::Running) {
            self.decode(ctx)?;
            self.output.discard();
        }
        let size = self.size.unwrap_or(0);
        let missing = size.saturating_sub(self.output.decoded());
        if missing > 0 {
            let left = self.clearable.checked_sub(missing);
            self.clearable = left.unwrap_or(self.clearable);
            self.output.skip(missing, left.is_none());
            if !matches!(self.state, State::Failed(_)) {
                self.state = State::Failed(too_short());
            }
        }
        Ok(())
    }

    /// Decode some more, after all that has been decoded was passed on. Only
    /// problems that are not those of the file are returned.
    fn decode(&mut self, ctx: &Ctx) -> Result<()> {
        ctx.check_cancelled()?;
        self.input.set_ctx(ctx);
        let start = self.output.begin();
        let mut limit = self.output.window.end().min(start + Self::RUN);
        let left = self
            .size
            .map(|size| size.saturating_sub(self.output.decoded()));
        if let Some(left) = left {
            // After the last byte there can only be a mark for the end.
            let left = usize::try_from(left).unwrap_or(usize::MAX);
            limit = limit.min(start.saturating_add(left.max(1)));
        }
        let (input, output) = (&mut self.input, &mut self.output);
        let ended = match self.codec {
            _ if input.is_empty() => Ok(true),
            Codec::Rar15 => match (&mut self.rar15, self.size, left) {
                (_, _, Some(0)) => Ok(true),
                (Some(decoder), Some(size), _) => {
                    decoder.run(input, output, limit, size).map(|()| false)
                }
                _ => Err(Error::corrupt("invalid RAR 1.5 stream")),
            },
            Codec::Rar20 => match &mut self.rar20 {
                Some(decoder) if left == Some(0) => {
                    // Whatever is wrong here is a problem of the next file.
                    let _ = decoder.finish(input);
                    Ok(true)
                }
                Some(decoder) => decoder.run(input, output, limit).map(|()| false),
                None => Ok(true),
            },
            Codec::Rar29 => match &mut self.rar29 {
                Some(decoder) => decoder.run(input, output, limit, ctx.limits()),
                None => Ok(true),
            },
            _ => match &mut self.rar50 {
                Some(decoder) => decoder.run(input, output, limit),
                None => Ok(true),
            },
        };
        let is_excess = left == Some(0) && self.output.window.position() > start;
        self.state = match ended {
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => State::Failed(error),
            Ok(true) => State::Ended,
            Ok(false) if is_excess => State::Ended,
            Ok(false) => State::Running,
        };
        if is_excess {
            self.output.window.set_position(start);
        }
        Ok(())
    }
}
