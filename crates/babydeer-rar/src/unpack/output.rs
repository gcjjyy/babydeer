//! What becomes of the decoded data: it stays in the window for later
//! repetitions and is passed on, some parts of it after a filter.

use std::{collections::VecDeque, ops::Range};

use babydeer_core::{Error, Result};

use super::{
    filters::{Filter, Workspace},
    vm::check_steps,
    window::Window,
};

/// A part of a file that has to be transformed after unpacking.
pub(crate) struct Region {
    /// Position in the file.
    pub start: u64,
    pub len: usize,
    pub filter: Filter,
}

#[derive(Default)]
pub(crate) struct Output {
    pub window: Window,
    /// Where in the window the data begins that has not been passed on yet.
    from: usize,
    /// Position of this data in the file.
    position: u64,
    /// Filters for data that has not been passed on yet, by position.
    regions: VecDeque<Region>,
    /// Unfiltered data of the first region as far as it is there, or filtered
    /// data that is waiting to be passed on.
    buffer: Vec<u8>,
    ready: Range<usize>,
    workspace: Workspace,
}

impl Output {
    /// More filters than this never wait for their data at the same time.
    const MAX_REGIONS: usize = 8192;
    /// Filters for the same region. RAR never uses more than one, and each of
    /// them takes as long as the region is large.
    const MAX_PER_REGION: usize = 8;
    pub const MAX_REGION: usize = 1 << 22;

    /// Begin with another file.
    pub fn start(&mut self) {
        self.from = self.window.position();
        self.position = 0;
        self.regions.clear();
        self.buffer.clear();
        self.ready = 0..0;
        self.workspace.steps = 0;
    }

    /// Number of bytes of the file that have been decoded.
    pub fn decoded(&self) -> u64 {
        self.position + (self.window.position() - self.from) as u64
    }

    /// Prepare the window for the next run of the decoder. Everything decoded
    /// before has been passed on.
    pub fn begin(&mut self) -> usize {
        self.from = self.window.begin();
        self.from
    }

    /// Filter `len` bytes that begin `offset` bytes after the present end of
    /// the data.
    pub fn filter(&mut self, offset: u64, len: usize, filter: Filter) -> Result<()> {
        let start = self.decoded().saturating_add(offset);
        if self.regions.len() >= Self::MAX_REGIONS || len > Self::MAX_REGION {
            return Err(Error::corrupt("the packed data contains invalid filters"));
        }
        if let Some(last) = self.regions.back() {
            let is_same = start == last.start && len == last.len;
            if !is_same && start < last.start + last.len as u64 {
                return Err(Error::corrupt(
                    "the packed data contains overlapping filters",
                ));
            }
        }
        let same = self.regions.iter().rev().take_while(|r| r.start == start);
        if same.count() >= Self::MAX_PER_REGION {
            return Err(Error::corrupt("the packed data contains too many filters"));
        }
        if len > 0 {
            self.regions.push_back(Region { start, len, filter });
        }
        Ok(())
    }

    /// Pass on decoded data. Returns zero if there is none before the next run
    /// of the decoder.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        loop {
            if !self.ready.is_empty() {
                let n = self.ready.len().min(buf.len());
                let from = self.ready.start;
                buf[..n].copy_from_slice(&self.buffer[from..from + n]);
                self.ready.start += n;
                return Ok(n);
            }
            let available = self.window.position() - self.from;
            if available == 0 {
                return Ok(0);
            }
            let next = self.regions.front().map_or(u64::MAX, |r| r.start);
            let until = next.saturating_sub(self.position);
            if until == 0 {
                self.collect(available)?;
                continue;
            }
            let n = available
                .min(buf.len())
                .min(usize::try_from(until).unwrap_or(usize::MAX));
            buf[..n].copy_from_slice(self.window.data(self.from, self.from + n));
            self.advance(n);
            return Ok(n);
        }
    }

    fn advance(&mut self, count: usize) {
        self.from += count;
        self.position += count as u64;
    }

    /// Add to the data of the first region and filter it once it is complete.
    fn collect(&mut self, available: usize) -> Result<()> {
        let Some(&Region { start, len, .. }) = self.regions.front() else {
            return Ok(());
        };
        if self.ready.end != 0 {
            self.ready = 0..0;
            self.buffer.clear();
        }
        let n = available.min(len.saturating_sub(self.buffer.len()));
        self.buffer
            .extend_from_slice(self.window.data(self.from, self.from + n));
        self.advance(n);
        if self.buffer.len() < len {
            return Ok(());
        }
        // Several filters for the same region work one after the other.
        while let Some(region) = self.regions.pop_front_if(|r| r.start == start) {
            let (data, workspace) = (&mut self.buffer, &mut self.workspace);
            region.filter.apply(data, start, workspace)?;
            check_steps(workspace.steps, self.position)?;
        }
        self.ready = 0..self.buffer.len();
        Ok(())
    }

    /// The decoder has come to the end of the file. If a region is not complete,
    /// its data is passed on as it is.
    pub fn end(&mut self) {
        self.regions.clear();
        if self.ready.end == 0 {
            self.ready = 0..self.buffer.len();
        }
    }

    /// Go on as if `count` zeros had been decoded and passed on. That can take
    /// some time, but not if what came before may be forgotten.
    pub fn skip(&mut self, count: u64, may_forget: bool) {
        self.discard();
        if may_forget {
            self.window.forget();
        } else {
            self.window.skip(count);
        }
        self.from = self.window.position();
        self.position = self.position.saturating_add(count);
    }

    /// Drop what has not been passed on. Programs are run nevertheless, because
    /// they count their runs and can keep something for the next one, unless
    /// they have taken too long already.
    pub fn discard(&mut self) {
        let is_program = |r: &Region| matches!(r.filter, Filter::Program(..));
        while self.regions.iter().any(is_program)
            && check_steps(self.workspace.steps, self.position).is_ok()
        {
            match self.read(&mut [0; 4096]) {
                Ok(0) => return,
                Ok(_) => {}
                Err(_) => self.buffer.clear(),
            }
        }
        self.position = self.decoded();
        self.from = self.window.position();
        while self
            .regions
            .front()
            .is_some_and(|r| r.start < self.position)
        {
            self.regions.pop_front();
        }
        self.buffer.clear();
        self.ready = 0..0;
    }
}
