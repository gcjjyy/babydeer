//! The compression methods of LHA and its relatives.
//!
//! LArc, LHarc, LHA, PMarc and others made archives of the same layout with their
//! own methods. All of them replace repetitions by references to earlier data;
//! they differ in how bytes and references are written down. ARJ and ZOO took over
//! the most successful one, `-lh5-`.
//!
//! | method            | window  | coding                                       |
//! |-------------------|---------|----------------------------------------------|
//! | `lzs`, `lz5`      | 2, 4 K  | bits or bytes, see `larc`                    |
//! | `lh1`, `lh2`      | 4, 8 K  | adaptive Huffman codes, see `adaptive`       |
//! | `lh3`             | 8 K     | Huffman codes per block, see `lh3`           |
//! | `lh4` ... `lhx`   | 4 – 512 K | Huffman codes per block, see `blocks`      |
//! | `pm1`, `pm2`      | 16, 8 K | places in a list of recent bytes, see `pmarc` |
//! | "fastest" of ARJ  | 16 K    | numbers of variable size, see `fastest`      |
//!
//! The data does not tell where it ends (except for ZOO), so the unpacked size has
//! to be known.

mod adaptive;
mod bits;
mod blocks;
mod encoder;
mod fastest;
mod larc;
mod lh3;
mod matches;
mod pmarc;
mod prefix;
mod window;

use std::{
    fmt,
    io::{self, Read},
};

use babydeer_core::Error;

pub(crate) use self::bits::BitReader;
use self::{
    adaptive::{Lh1, Lh2},
    blocks::BlockDecoder,
    larc::Lz5,
    lh3::Lh3,
    pmarc::{Pm1, Pm2},
    window::Window,
};
pub use self::{
    bits::{BitString, BitWriter},
    blocks::BlockFormat,
    encoder::{Encoder, MIN_LAST_PIECE_LEN, PIECE_LEN},
};

/// A compression method. Stored data needs none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Lzs,
    Lz5,
    Lh1,
    Lh2,
    Lh3,
    Blocks(BlockFormat),
    Pm1,
    Pm2,
    /// Method 4 of ARJ. The other ones are `Blocks(BlockFormat::LH7)`.
    ArjFastest,
}

enum State {
    Lzs,
    Lz5(Lz5),
    Lh1(Box<Lh1>),
    Lh2(Box<Lh2>),
    Lh3(Lh3),
    Blocks(BlockDecoder),
    Pm1(Box<Pm1>),
    Pm2(Box<Pm2>),
    ArjFastest,
}

fn corrupt(message: &'static str) -> io::Error {
    Error::corrupt(message).into()
}

fn truncated() -> io::Error {
    Error::truncated("the compressed data ends too early").into()
}

/// Unpacks data of a known size.
///
/// Everything that comes before damaged data is delivered before the error.
pub struct Decoder<R> {
    input: BitReader<R>,
    window: Window,
    state: State,
    /// How much is still to be unpacked.
    left: u64,
    /// What stopped the decoder.
    error: Option<io::Error>,
}

impl<R> fmt::Debug for Decoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("left", &self.left)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<R: Read> Decoder<R> {
    pub fn new(method: Method, input: R, size: u64) -> Self {
        // References that reach before the start of the data find blanks, because
        // that is what the window of LHarc was filled with.
        let blanks = |len| vec![b' '; len];
        let (history, state) = match method {
            Method::Lzs => (larc::lzs_history(), State::Lzs),
            Method::Lz5 => (larc::lz5_history(), State::Lz5(Lz5::new())),
            Method::Lh1 => (blanks(Lh1::WINDOW), State::Lh1(Box::new(Lh1::new()))),
            Method::Lh2 => (blanks(Lh2::WINDOW), State::Lh2(Box::new(Lh2::new()))),
            Method::Lh3 => (blanks(Lh3::WINDOW), State::Lh3(Lh3::new())),
            Method::Blocks(format) => (
                blanks(format.window_size()),
                State::Blocks(BlockDecoder::new(format)),
            ),
            Method::Pm1 => (blanks(Pm1::WINDOW), State::Pm1(Box::new(Pm1::new()))),
            Method::Pm2 => (blanks(Pm2::WINDOW), State::Pm2(Box::new(Pm2::new()))),
            Method::ArjFastest => (blanks(fastest::WINDOW), State::ArjFastest),
        };
        Decoder {
            input: BitReader::new(input),
            window: Window::new(history, size),
            state,
            left: size,
            error: None,
        }
    }

    /// Number of input bytes behind the ones that were needed. Reads the input to
    /// its end, so nothing more can be unpacked afterwards.
    pub fn unused_input(mut self) -> io::Result<u64> {
        self.input.count_unused()
    }

    fn unpack(&mut self) -> io::Result<()> {
        let (input, window) = (&mut self.input, &mut self.window);
        match &mut self.state {
            State::Lzs => larc::run_lzs(input, window),
            State::Lz5(state) => state.run(input, window),
            State::Lh1(state) => state.run(input, window),
            State::Lh2(state) => state.run(input, window),
            State::Lh3(state) => state.run(input, window),
            State::Blocks(state) => state.run(input, window),
            State::Pm1(state) => state.run(input, window),
            State::Pm2(state) => state.run(input, window),
            State::ArjFastest => fastest::run(input, window),
        }
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.window.take(buf);
            if n > 0 {
                return Ok(n);
            }
            if let Some(error) = self.error.take() {
                self.left = 0;
                return Err(error);
            }
            if self.left == 0 {
                return Ok(0);
            }
            self.window.make_room(self.left);
            self.error = self.unpack().err();
            let unpacked = self.window.cut_excess(self.left);
            self.left -= unpacked;
            if unpacked == 0 && self.error.is_none() {
                // The data has a mark for its end that came too early.
                self.left = 0;
            }
        }
    }
}
