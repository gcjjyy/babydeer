//! Blocks and segments, the outer structure of all ZPAQ files.
//!
//! ```text
//! block    [tag of 13 bytes] "zPQ" level(1 or 2) 1 header segment... FF
//! header   length(2)  hh hm ph pm  n components  0  HCOMP program ending in 0
//! segment  01 name 00 comment 00 00 data  FE | FD SHA-1(20)
//! ```
//!
//! The tag is there to find blocks in damaged files and behind other data; only
//! at the beginning of a file it may be missing. Level 1 is the older format,
//! which has no blocks without a model. `hh` to `pm` are the sizes of H and M for
//! the two programs as powers of two. The segments of a block share the state of
//! the model, so they can only be decoded in order. The checksum is that of the
//! original data.
//!
//! See the specification, <https://mattmahoney.net/dc/zpaq206.pdf>.

use std::sync::{Arc, atomic::AtomicBool};

use babydeer_core::{Ctx, Error, Result, source::SharedSource};
use sha1::{Digest, Sha1};

use super::{
    coder::{Decoder, Input, skip_modelled, skip_stored},
    model::{Predictor, component_len, component_memory},
    post::{Coded, PostProcessor},
    vm::{self, Budget, Machine},
};

pub const MAGIC: [u8; 3] = *b"zPQ";

/// Names and comments of segments; the limit of zpaq for file names is lower.
const MAX_TEXT: usize = 1 << 20;

/// Sizes, model and context program of a block.
#[derive(Debug, Clone, Default)]
pub struct Header {
    /// `hh`, `hm`, `ph`, `pm`.
    sizes: [u8; 4],
    components: Vec<u8>,
    program: Vec<u8>,
}

impl Header {
    /// Read what follows the magic number.
    fn read(input: &mut Input) -> Result<Self> {
        let [level, kind] = input.take()?;
        if !(1..=2).contains(&level) || kind != 1 {
            return Err(Error::unsupported_format(
                "this version of the ZPAQ format is not supported",
            ));
        }
        let mut left = usize::from(u16::from_le_bytes(input.take()?));
        let mut bytes = Vec::with_capacity(left);
        while left > 0 {
            let chunk = input.available()?;
            let n = chunk.len().min(left);
            if n == 0 {
                return Err(Error::truncated("the archive ends in a block header"));
            }
            bytes.extend_from_slice(&chunk[..n]);
            input.consume(n);
            left -= n;
        }
        let header = Self::parse(&bytes)
            .ok_or_else(|| Error::corrupt("a block has an invalid model description"))?;
        if level == 1 && header.components.is_empty() {
            return Err(Error::corrupt("a block of the old format has no model"));
        }
        Ok(header)
    }

    /// Take a header apart that starts behind its length.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let (sizes, rest) = bytes.split_first_chunk()?;
        let (&count, rest) = rest.split_first()?;
        let mut len = 0;
        for _ in 0..count {
            len += match component_len(*rest.get(len)?) {
                0 => return None,
                n => n,
            };
        }
        let (components, rest) = rest.split_at_checked(len)?;
        let program = rest.strip_prefix(&[0])?;
        program.ends_with(&[0]).then(|| Header {
            sizes: *sizes,
            components: components.to_vec(),
            program: program.to_vec(),
        })
    }

    pub fn has_model(&self) -> bool {
        !self.components.is_empty()
    }

    /// The model in its initial state, if there is one.
    pub fn predictor(&self) -> Result<Option<Predictor>> {
        if !self.has_model() {
            return Ok(None);
        }
        let [h_bits, m_bits, ..] = self.sizes;
        let program = Machine::new(&self.program, h_bits, m_bits)?;
        Predictor::new(&self.components, program).map(Some)
    }

    /// Memory of both programs.
    fn program_memory(&self) -> u64 {
        let [hh, hm, ph, pm] = self.sizes;
        vm::memory(hh, hm).saturating_add(vm::memory(ph, pm))
    }

    /// Memory needed for unpacking `size` bytes.
    pub fn memory(&self, size: u64) -> u64 {
        let [hh, hm, ph, pm] = self.sizes;
        // Our own post-processors work in the output.
        let mut total = vm::memory(hh, hm).saturating_add(vm::memory(ph, pm).max(size));
        let mut rest = self.components.as_slice();
        while let Some(&kind) = rest.first() {
            let (spec, tail) = rest.split_at(component_len(kind).clamp(1, rest.len()));
            total = total.saturating_add(component_memory(spec));
            rest = tail;
        }
        total
    }
}

impl Header {
    /// What the block was compressed with. The names are those of the parts that
    /// methods of zpaq consist of.
    pub fn method(&self) -> String {
        let model = self.has_model();
        // How much memory the program undoing the transform needs gives it away.
        let transform = match self.sizes {
            [9, 16, 0, 0] => "",
            [9, 16, 0, _] => "LZ77",
            [9, 16, ph, pm] if ph == pm => "BWT",
            [0, 0, 0, 0] if !model => "",
            _ => "ZPAQL",
        };
        match (transform, model) {
            ("", false) => "Store".into(),
            ("", true) => "CM".into(),
            (transform, false) => transform.into(),
            (transform, true) => format!("{transform} CM"),
        }
    }
}

/// What is known about a segment before it is decoded.
#[derive(Debug, Clone, Default)]
pub struct Segment {
    pub name: Vec<u8>,
    pub comment: Vec<u8>,
}

impl Segment {
    /// The unpacked size at the start of the comment. All known programs write
    /// it, but nothing in the format demands it.
    pub fn size(&self) -> Option<u64> {
        let digits = self.comment.split(|&b| b == b' ').next()?;
        std::str::from_utf8(digits).ok()?.parse().ok()
    }
}

/// The tag and the magic number.
pub const MARK: [u8; 16] = *b"\x37\x6b\x53\x74\xa0\x31\x83\xd3\x8c\xb2\x28\xb0\xd3zPQ";

/// Expect a block at the current position. Afterwards the input is behind the
/// magic number. `false` at the end of the archive.
pub fn expect_block(input: &mut Input) -> Result<bool> {
    let at_start = input.position() == 0;
    let mut seen = Vec::with_capacity(MARK.len());
    while seen.len() < MARK.len() {
        let Some(byte) = input.next()? else { break };
        seen.push(byte);
        if at_start && seen == MAGIC {
            return Ok(true);
        }
    }
    if seen == MARK {
        Ok(true)
    } else if seen.is_empty() {
        Ok(false)
    } else if MARK.starts_with(&seen) {
        Err(Error::truncated(
            "the archive ends in the middle of a block",
        ))
    } else {
        Err(Error::corrupt(
            "a block does not begin where the previous one ends",
        ))
    }
}

/// Look for a block from the current position on and return where it starts.
/// Afterwards the input is behind the magic number.
pub fn search_block(input: &mut Input, ctx: &Ctx) -> Result<Option<u64>> {
    let mut matched = 0;
    loop {
        ctx.check_cancelled()?;
        let start = input.position();
        let chunk = input.available()?;
        if chunk.is_empty() {
            return Ok(None);
        }
        let mut at = 0;
        while let Some(&byte) = chunk.get(at) {
            if matched == 0 && byte != MARK[0] {
                let next = chunk[at..].iter().position(|&b| b == MARK[0]);
                at = next.map_or(chunk.len(), |n| at + n);
                continue;
            }
            at += 1;
            // The first byte does not occur a second time.
            matched = if byte == MARK[matched] {
                matched + 1
            } else {
                usize::from(byte == MARK[0])
            };
            if matched == MARK.len() {
                input.consume(at);
                return Ok(Some(start + at as u64 - MARK.len() as u64));
            }
        }
        input.consume(at);
    }
}

/// Reads one block: segment after segment, each either decoded or skipped.
pub struct BlockReader {
    header: Header,
    ctx: Ctx,
    stage: Stage,
    /// Some segment has been skipped, so later ones cannot be decoded.
    skipped: bool,
    /// Between the start and the end of the data of a segment.
    inside: bool,
    /// Set when nobody waits for the data any more.
    stop: Option<Arc<AtomicBool>>,
}

enum Stage {
    /// Nothing decoded yet, which is all that listing needs.
    Fresh(Input),
    Decoding {
        coded: Box<Coded>,
        post: Option<PostProcessor>,
    },
    /// Decoding failed to start.
    Broken,
}

impl std::fmt::Debug for BlockReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockReader")
            .field("header", &self.header)
            .finish_non_exhaustive()
    }
}

impl BlockReader {
    /// `input` is behind the magic number.
    pub fn new(mut input: Input, ctx: &Ctx) -> Result<Self> {
        Ok(BlockReader {
            header: Header::read(&mut input)?,
            ctx: ctx.clone(),
            stage: Stage::Fresh(input),
            skipped: false,
            inside: false,
            stop: None,
        })
    }

    /// Give up decoding with "cancelled" once `stop` is set.
    pub fn stop_with(&mut self, stop: Arc<AtomicBool>) {
        self.stop = Some(stop);
    }

    /// Open the block at `start`.
    pub fn open(source: &SharedSource, start: u64, len: u64, ctx: &Ctx) -> Result<Self> {
        let mut input = Input::new(source.clone(), start, len);
        if !expect_block(&mut input)? {
            return Err(Error::truncated("the archive ends where a block should be"));
        }
        Self::new(input, ctx)
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    fn input(&mut self) -> Result<&mut Input> {
        match &mut self.stage {
            Stage::Fresh(input) => Ok(input),
            Stage::Decoding { coded, .. } => Ok(&mut coded.input),
            Stage::Broken => Err(Error::corrupt("a block cannot be decoded")),
        }
    }

    pub fn position(&mut self) -> Result<u64> {
        Ok(self.input()?.position())
    }

    pub fn into_input(self) -> Option<Input> {
        match self.stage {
            Stage::Fresh(input) => Some(input),
            Stage::Decoding { coded, .. } => Some(coded.input),
            Stage::Broken => None,
        }
    }

    /// The header of the next segment, `None` at the end of the block.
    pub fn next_segment(&mut self) -> Result<Option<Segment>> {
        let input = self.input()?;
        match input.byte()? {
            255 => return Ok(None),
            1 => {}
            _ => return Err(Error::corrupt("a block contains something unknown")),
        }
        let segment = Segment {
            name: input.text(MAX_TEXT)?,
            comment: input.text(MAX_TEXT)?,
        };
        if input.byte()? != 0 {
            return Err(Error::corrupt("a segment has an invalid header"));
        }
        self.inside = false;
        Ok(Some(segment))
    }

    /// Decode more of the current segment and append it to `out`, which holds what
    /// the segment has yielded so far from `start` on. Returns `false` at the end;
    /// before that at least one byte is added.
    ///
    /// The caller has checked [`Header::memory`] against the limits.
    pub fn read(&mut self, out: &mut Vec<u8>, start: usize, goal: usize) -> Result<bool> {
        if self.skipped {
            return Err(Error::internal("a segment depends on one that was skipped"));
        }
        if let Stage::Fresh(_) = self.stage {
            let model = self.header.predictor()?;
            let Stage::Fresh(input) = std::mem::replace(&mut self.stage, Stage::Broken) else {
                return Err(Error::internal("the state of a block changed"));
            };
            self.stage = Stage::Decoding {
                coded: Box::new(Coded::new(
                    input,
                    Decoder::new(model),
                    Budget::new(&self.ctx, self.header.program_memory(), self.stop.clone()),
                )),
                post: None,
            };
        }
        let Stage::Decoding { coded, post } = &mut self.stage else {
            return Err(Error::corrupt("a block cannot be decoded"));
        };
        if !self.inside {
            coded.start_segment();
            self.inside = true;
        }
        let post = match post {
            Some(post) => post,
            None => {
                let [.., ph, pm] = self.header.sizes;
                post.insert(PostProcessor::new(coded, ph, pm)?)
            }
        };
        post.read(coded, out, start, goal)
    }

    /// Whether `read` has to find all earlier output of the segment in the buffer.
    pub fn needs_history(&self) -> bool {
        matches!(&self.stage, Stage::Decoding { post: Some(post), .. } if post.needs_history())
    }

    /// Skip the data of the current segment, of which nothing has been read.
    pub fn skip(&mut self) -> Result<()> {
        self.skipped = true;
        let modelled = self.header.has_model();
        let input = self.input()?;
        if modelled {
            skip_modelled(input)
        } else {
            skip_stored(input)
        }
    }

    /// The checksum behind the data, if there is one.
    pub fn end_segment(&mut self) -> Result<Option<[u8; 20]>> {
        let input = self.input()?;
        match input.byte()? {
            254 => Ok(None),
            253 => Ok(Some(input.take()?)),
            _ => Err(Error::corrupt("a segment does not end where it should")),
        }
    }

    /// Decode and verify the rest of the current segment, which must not yield
    /// more than `max` bytes.
    pub fn read_all(&mut self, max: u64) -> Result<Vec<u8>> {
        const STEP: usize = 1 << 18;
        let mut out = Vec::new();
        let mut goal = STEP;
        while self.read(&mut out, 0, goal)? {
            self.ctx.check_cancelled()?;
            if out.len() as u64 > max {
                break;
            }
            goal = out.len() + STEP;
        }
        if out.len() as u64 > max {
            return Err(Error::corrupt("a segment is larger than it should be"));
        }
        match self.end_segment()? {
            Some(expected) if Sha1::digest(&out) != expected => {
                Err(Error::checksum("the SHA-1 of a segment is wrong"))
            }
            _ => Ok(out),
        }
    }
}
