//! Finding the members of an archive.
//!
//! There is no list of contents, so this goes from one record to the next
//! without looking at the data between them.
//!
//! # Damaged archives
//!
//! Records do not refer to each other. After a damaged one, the search goes on
//! at the next place that looks like the beginning of a member. Where that is
//! also depends on the member before the damage: if its size is wrong, good
//! members may lie in what seems to be its data.

use babydeer_core::{
    Ctx, Error, ErrorCode, Result,
    source::{SharedSource, SourceExt},
};

use crate::{
    content::{PackedReader, unpack},
    layout::{
        BadHead, COMMENTS, END, FLAG_ENCRYPTED, Head, MAX_HEAD_LEN, MEMBER, METHOD_OBFUSCATED,
        METHOD_STORE, MORE_VOLUMES, NO_MORE_VOLUMES, TRAILER_LEN, VOLUME, VOLUME_HEADER_LEN,
        is_trailer,
    },
};
use babydeer_codecs::zipcrypto::HEADER_LEN as CIPHER_HEADER_LEN;

const END_LEN: usize = TRAILER_LEN as usize;

/// Enough for a few dozen small members.
const WINDOW: usize = 16 << 10;

/// Longest name accepted when guessing whether something is a member.
const PLAUSIBLE_NAME: u16 = 4096;

/// In a damaged archive at most this much is read and unpacked to find out which
/// members are good.
const VERIFY_BUDGET: u64 = 4 << 30;

/// Number of a comment that belongs to the archive.
pub const ARCHIVE_COMMENT: u32 = u32::MAX;

/// A file or folder in the archive. Positions refer to the joined payloads of
/// all volumes.
#[derive(Debug, Clone)]
pub struct Member {
    pub head: Head,
    /// Position of the record.
    pub start: u64,
    /// Position of the data, behind the header of the cipher.
    pub data: u64,
    /// Length of the data that is there. In damaged archives it may differ from
    /// what the head says.
    pub packed: u64,
    /// The member has no damage that shows without unpacking it.
    pub whole: bool,
}

impl Member {
    pub fn end(&self) -> u64 {
        self.data.saturating_add(self.packed)
    }

    pub fn name_start(&self) -> u64 {
        self.start.saturating_add(self.head.len() as u64)
    }

    fn cipher_header_len(&self) -> u64 {
        if self.head.is_encrypted() {
            CIPHER_HEADER_LEN as u64
        } else {
            0
        }
    }
}

/// What a scan has found.
#[derive(Debug, Default)]
pub struct Found {
    pub members: Vec<Member>,
    /// The names of all members in a row.
    pub names: Vec<u8>,
    /// Number of a member or [`ARCHIVE_COMMENT`], and the text.
    pub comments: Vec<(u32, Vec<u8>)>,
    pub damaged: bool,
    /// Where the archive ends, if there is a mark.
    pub end: Option<u64>,
}

enum Record {
    Member(Member),
    Comments,
    End,
}

/// Go through the whole archive. `gaps` are positions at which something is
/// missing. Errors are fatal unless `lenient`.
pub fn scan(stream: &SharedSource, gaps: &[u64], lenient: bool, ctx: &Ctx) -> Result<Found> {
    let mut scanner = Scanner::new(stream, gaps, ctx);
    let error = match scanner.scan() {
        Ok(()) => {
            scanner.found.damaged = !gaps.is_empty();
            return Ok(scanner.found);
        }
        Err(e) if lenient && is_damage(&e) => e,
        Err(e) => return Err(e),
    };
    let mut scanner = Scanner::new(stream, gaps, ctx);
    scanner.found.damaged = true;
    scanner.salvage()?;
    if scanner.found.members.is_empty() {
        return Err(error);
    }
    Ok(scanner.found)
}

/// For messages; correct as long as there is a single volume.
fn offset_in_file(at: u64) -> u64 {
    at.saturating_add(VOLUME_HEADER_LEN)
}

fn is_damage(error: &Error) -> bool {
    matches!(error.code(), ErrorCode::Corrupt | ErrorCode::Truncated)
}

struct Scanner<'a> {
    stream: &'a SharedSource,
    gaps: &'a [u64],
    ctx: &'a Ctx,
    window: Window,
    found: Found,
    verify_budget: u64,
}

impl<'a> Scanner<'a> {
    fn new(stream: &'a SharedSource, gaps: &'a [u64], ctx: &'a Ctx) -> Self {
        Scanner {
            stream,
            gaps,
            ctx,
            window: Window::default(),
            found: Found::default(),
            verify_budget: VERIFY_BUDGET,
        }
    }

    fn scan(&mut self) -> Result<()> {
        let mut at = 0;
        loop {
            self.check_progress()?;
            let member = match self.record(at)? {
                Record::Member(member) => member,
                Record::Comments => return self.comments(at),
                Record::End => {
                    self.found.end = Some(at.saturating_add(TRAILER_LEN));
                    return Ok(());
                }
            };
            if !member.whole {
                return Err(Error::truncated(
                    "the archive breaks off in the data of a file",
                ));
            }
            at = member.end();
            self.push(member)?;
        }
    }

    fn check_progress(&self) -> Result<()> {
        if self.found.members.len().is_multiple_of(256) {
            self.ctx.check_cancelled()?;
        }
        Ok(())
    }

    /// The next position after `at` behind which nothing is known.
    fn limit(&self, at: u64) -> u64 {
        let gap = self.gaps.partition_point(|&gap| gap <= at);
        self.gaps
            .get(gap)
            .copied()
            .unwrap_or_else(|| self.stream.size())
    }

    /// Up to `len` bytes at `at`, fewer in front of a gap and at the end.
    fn peek(&mut self, at: u64, len: usize) -> Result<&[u8]> {
        let available = self.limit(at).saturating_sub(at);
        let len = usize::try_from(available).unwrap_or(usize::MAX).min(len);
        self.window.read(self.stream, at, len)
    }

    fn signature(&mut self, at: u64) -> Result<Option<[u8; 4]>> {
        Ok(self.peek(at, 4)?.first_chunk().copied())
    }

    fn record(&mut self, at: u64) -> Result<Record> {
        match self.signature(at)? {
            Some(MEMBER) => self.member(at).map(Record::Member),
            Some(COMMENTS) => Ok(Record::Comments),
            Some(END) => self.end(at),
            Some(_) => Err(Error::corrupt(format!(
                "there is no valid file header at offset {}",
                offset_in_file(at)
            ))),
            None => Err(Error::truncated("the end of the archive is missing")),
        }
    }

    /// Check the end record at `at`. A single wrong bit makes its signature out of
    /// that of a member, and all other files would be missing without a word.
    fn end(&mut self, at: u64) -> Result<Record> {
        let bytes = self.peek(at, END_LEN)?;
        if bytes.len() < END_LEN {
            return Err(Error::truncated("the archive breaks off in its end record"));
        }
        if !is_trailer(bytes, NO_MORE_VOLUMES) {
            return Err(Error::corrupt(format!(
                "the end record at offset {} is damaged",
                offset_in_file(at)
            )));
        }
        Ok(Record::End)
    }

    /// Parse the member at `at`, whatever its signature.
    fn member(&mut self, at: u64) -> Result<Member> {
        let (head, len) = Head::parse(self.peek(at, MAX_HEAD_LEN)?).map_err(|e| match e {
            BadHead::Short => Error::truncated("the archive breaks off in a file header"),
            BadHead::Width => Error::corrupt(format!(
                "the file header at offset {} is damaged",
                offset_in_file(at)
            )),
        })?;
        if head.name_len == 0 {
            return Err(Error::corrupt(format!(
                "the file at offset {} has no name",
                offset_in_file(at)
            )));
        }
        let mut member = Member {
            head,
            start: at,
            data: at.saturating_add(len as u64 + u64::from(head.name_len)),
            packed: head.body.map_or(0, |body| body.packed),
            whole: true,
        };
        member.data = member.data.saturating_add(member.cipher_header_len());
        let Some(available) = self.limit(at).checked_sub(member.data) else {
            return Err(Error::truncated("the archive breaks off in a file header"));
        };
        if member.packed > available {
            member.packed = available;
            member.whole = false;
        }
        Ok(member)
    }

    fn name(&mut self, member: &Member) -> Result<&[u8]> {
        self.peek(member.name_start(), member.head.name_len.into())
    }

    fn push(&mut self, member: Member) -> Result<()> {
        let count = self.found.members.len() as u64 + 1;
        self.ctx.limits().check_entries(count)?;
        let name = self.name(&member)?.to_vec();
        self.found.names.extend(name);
        self.found.members.push(member);
        Ok(())
    }

    /// Read the comments, which are the last thing in an archive. No genuine
    /// archive with comments has turned up yet, so problems in here are no
    /// reason to refuse the archive.
    fn comments(&mut self, at: u64) -> Result<()> {
        let mut at = at.saturating_add(4);
        loop {
            let Some(&[i0, i1, i2, i3, l0, l1]) = self.peek(at, 6)?.first_chunk() else {
                return Ok(());
            };
            if [i0, i1, i2, i3] == END {
                self.found.end = Some(at.saturating_add(TRAILER_LEN));
                return Ok(());
            }
            let len = u16::from_le_bytes([l0, l1]);
            let text = self.peek(at.saturating_add(6), len.into())?.to_vec();
            if text.len() < usize::from(len) {
                return Ok(());
            }
            at = at.saturating_add(6 + u64::from(len));
            if len > 0 {
                let index = u32::from_le_bytes([i0, i1, i2, i3]);
                self.found.comments.push((index, text));
            }
        }
    }
}

/// Reading damaged archives.
impl Scanner<'_> {
    fn salvage(&mut self) -> Result<()> {
        let mut at = 0;
        loop {
            self.check_progress()?;
            let next = match self.record(at) {
                Ok(Record::Member(member)) => {
                    let end = member.end();
                    self.accept(member)?.then_some(end)
                }
                Ok(Record::Comments) => return self.comments(at),
                // Perhaps only that of an archive within the archive.
                Ok(Record::End) => {
                    let Some(next) = self.find(at.saturating_add(TRAILER_LEN))? else {
                        return Ok(());
                    };
                    Some(next)
                }
                Err(e) if is_damage(&e) => None,
                Err(e) => return Err(e),
            };
            at = match next {
                Some(next) => next,
                None => match self.resume(at)? {
                    Some(next) => next,
                    None => return Ok(()),
                },
            };
        }
    }

    /// Add a member if it is credible.
    fn accept(&mut self, member: Member) -> Result<bool> {
        let is_good = member.whole && self.is_record(member.end())?;
        if !is_good && !self.is_plausible(&member)? {
            return Ok(false);
        }
        self.push(member)?;
        Ok(true)
    }

    fn is_record(&mut self, at: u64) -> Result<bool> {
        let signature = self.signature(at)?;
        Ok(matches!(signature, Some(MEMBER | COMMENTS | END)))
    }

    /// Whether the header makes sense. That is so unlikely for random data that
    /// what follows the member does not matter.
    fn is_plausible(&mut self, member: &Member) -> Result<bool> {
        let head = member.head;
        let good_body = head.body.is_none_or(|body| {
            let expected = match body.method {
                METHOD_STORE => body.unpacked..=body.unpacked,
                _ => 1..=body.unpacked.saturating_add(body.unpacked / 8 + 1024),
            };
            body.method <= METHOD_OBFUSCATED && body.unpacked > 0 && expected.contains(&body.packed)
        });
        Ok(good_body
            && (1..=PLAUSIBLE_NAME).contains(&head.name_len)
            && head.flags & !FLAG_ENCRYPTED == 0
            // Bits that no file or folder has.
            && head.attributes & 0x48 == 0
            && self
                .name(member)?
                .iter()
                .all(|&byte| byte >= b' ' && byte != 0x7f))
    }

    /// Find the member at which to go on when there is no good one at `at`.
    fn resume(&mut self, at: u64) -> Result<Option<u64>> {
        // Perhaps only the signature is damaged.
        if let Ok(member) = self.member(at)
            && member.whole
            && self.is_plausible(&member)?
            && self.is_record(member.end())?
        {
            let end = member.end();
            self.push(member)?;
            return Ok(Some(end));
        }
        // Otherwise the sizes of the member in front may be wrong, so that this is
        // not the place at which it ends.
        let suspect = match self.found.members.last() {
            Some(last) if last.end() == at => last.clone(),
            _ => return self.find(at.saturating_add(1)),
        };
        if self.holds_archive(&suspect)? {
            // Its files are not ours, but what comes right behind its end is.
            let next = self.find_if(suspect.data, |scanner, candidate| {
                Ok(candidate > at || scanner.is_behind_end(candidate)?)
            })?;
            if next.is_some_and(|next| next < at) {
                self.repair_last(&suspect, next)?;
            }
            return Ok(next);
        }
        let next = self.find(suspect.start.saturating_add(4))?;
        // Decoders ignore what follows the data they need.
        if let Some(next) = next
            && let Some(packed) = next.checked_sub(suspect.data)
            && packed < suspect.packed
        {
            let shorter = Member {
                packed,
                ..suspect.clone()
            };
            if self.verify(&shorter)? {
                self.replace_last(shorter)?;
                return Ok(Some(next));
            }
        }
        if self.verify(&suspect)? {
            return self.find(at.saturating_add(1));
        }
        self.repair_last(&suspect, next)?;
        Ok(next)
    }

    /// Exchange the last member, whose name may have got another length.
    fn replace_last(&mut self, member: Member) -> Result<()> {
        if let Some(last) = self.found.members.pop() {
            let start = self.found.names.len() - usize::from(last.head.name_len);
            self.found.names.truncate(start);
        }
        self.push(member)
    }

    /// Search for a plausible member, beginning at `from`.
    fn find(&mut self, from: u64) -> Result<Option<u64>> {
        self.find_if(from, |_, _| Ok(true))
    }

    /// Search for a plausible member that also meets another condition.
    fn find_if(
        &mut self,
        from: u64,
        condition: impl Fn(&mut Self, u64) -> Result<bool>,
    ) -> Result<Option<u64>> {
        let mut at = from;
        // Damages may be close to each other, so begin with small steps.
        let mut step = 4 << 10;
        loop {
            self.ctx.check_cancelled()?;
            let bytes = self.stream.read_up_to_at(at, step)?;
            for (offset, _) in bytes
                .windows(MEMBER.len())
                .enumerate()
                .filter(|(_, window)| *window == MEMBER)
            {
                let candidate = at.saturating_add(offset as u64);
                if let Ok(member) = self.member(candidate)
                    && self.is_plausible(&member)?
                    && condition(self, candidate)?
                {
                    return Ok(Some(candidate));
                }
            }
            if bytes.len() < step {
                return Ok(None);
            }
            at = at.saturating_add((step - MEMBER.len() + 1) as u64);
            step = (step * 2).min(1 << 20);
        }
    }

    /// The files of an ALZ archive that is stored in this one must not be taken
    /// for files of this one.
    fn holds_archive(&mut self, member: &Member) -> Result<bool> {
        let stored = member.head.body.is_some_and(|b| b.method == METHOD_STORE);
        Ok(stored && !member.head.is_encrypted() && self.signature(member.data)? == Some(VOLUME))
    }

    /// Whether an archive or a volume ends right in front of this position.
    fn is_behind_end(&mut self, at: u64) -> Result<bool> {
        let Some(start) = at.checked_sub(TRAILER_LEN) else {
            return Ok(false);
        };
        let end = self.peek(start, END_LEN)?;
        Ok(is_trailer(end, NO_MORE_VOLUMES) || is_trailer(end, MORE_VOLUMES))
    }

    /// Whether a member can be unpacked without errors.
    fn verify(&mut self, member: &Member) -> Result<bool> {
        let Some(body) = member.head.body.filter(|_| member.whole) else {
            return Ok(false);
        };
        // Packed data may be a lot longer than what comes out of it.
        let cost = body.unpacked.max(member.packed);
        if member.head.is_encrypted() || cost > self.verify_budget {
            return Ok(false);
        }
        self.verify_budget -= cost;
        let packed = PackedReader {
            data: self.stream.cursor_at(member.data, member.packed),
            keys: None,
            ctx: self.ctx,
        };
        let result = unpack(packed, &body).and_then(|mut content| {
            std::io::copy(&mut content, &mut std::io::sink())?;
            Ok(())
        });
        match result {
            Ok(()) => Ok(true),
            Err(e) if e.is_cancelled() => Err(e),
            Err(_) => Ok(false),
        }
    }

    /// Correct the last member now that it is known where the next one begins.
    fn repair_last(&mut self, member: &Member, next: Option<u64>) -> Result<()> {
        let limit = self.limit(member.start);
        let end = next.unwrap_or(limit).min(limit);
        let Some(body) = member.head.body else {
            return Ok(());
        };
        let overhead = member.head.len() as u64 + member.cipher_header_len();
        // Either the length of the name is wrong or that of the data.
        let name_len = (end - member.start)
            .checked_sub(overhead)
            .and_then(|len| len.checked_sub(body.packed))
            .and_then(|len| u16::try_from(len).ok())
            .filter(|&len| len != member.head.name_len);
        if let Some(name_len) = name_len {
            let mut renamed = member.clone();
            renamed.head.name_len = name_len;
            renamed.data = member.start + overhead + u64::from(name_len);
            renamed.packed = body.packed;
            renamed.whole = true;
            if self.is_plausible(&renamed)? && self.verify(&renamed)? {
                return self.replace_last(renamed);
            }
        }
        let mut packed = end.saturating_sub(member.data);
        if body.method == METHOD_STORE {
            packed = packed.min(body.unpacked);
        }
        if let Some(last) = self.found.members.last_mut()
            // An encrypted one could not be checked. It is only wrong for sure if
            // there is another member inside.
            && (end < member.end() || !member.head.is_encrypted())
        {
            last.packed = packed;
            last.whole = false;
        }
        Ok(())
    }
}

/// Buffered access for reading many small pieces at increasing positions.
#[derive(Default)]
struct Window {
    start: u64,
    bytes: Vec<u8>,
}

impl Window {
    /// `len` bytes at `at`, or fewer at the end of the stream.
    fn read(&mut self, stream: &SharedSource, at: u64, len: usize) -> Result<&[u8]> {
        let inside = |window: &Window| {
            let start = usize::try_from(at.checked_sub(window.start)?).ok()?;
            let end = start.checked_add(len)?;
            (end <= window.bytes.len()).then_some(start..end)
        };
        let range = match inside(self) {
            Some(range) => range,
            None => {
                self.bytes = stream.read_up_to_at(at, len.max(WINDOW))?;
                self.start = at;
                0..len.min(self.bytes.len())
            }
        };
        Ok(self.bytes.get(range).unwrap_or_default())
    }
}
