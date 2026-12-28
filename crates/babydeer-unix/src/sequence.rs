//! Archives without a table of contents, where one entry follows the other.
//!
//! tar, cpio and ar are like that, the first two also in compressed streams. The formats
//! know how to read a header, see [`Scan`]. Everything else is the same for all of them:
//! an archive is listed by going through it once. If it is compressed, this takes as long
//! as unpacking it, so the content can be handed out on the way. In a damaged archive the
//! next header is searched for.

use std::{
    collections::HashMap,
    io::{self, Read},
    ops::Range,
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Result,
    charset::{CodePage, NameDecoder, NameEncoding},
    format::OpenOptions,
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
    writer::RawEntry,
};

use crate::codec::{Codec, Decoding, Unpacked, Window, is_about_data, is_damage};

/// Bytes behind the end of an archive that are looked at.
const MAX_TRAILER_LEN: usize = 1 << 20;

/// Memory for the texts of an entry on average, and for some that are longer. The first is
/// what [`Limits::max_entries`](babydeer_core::Limits::max_entries) counts on, but names can
/// have any length, and a compressed archive with nothing but long ones is tiny.
const TEXT_LEN: u64 = 512;
const EXTRA_TEXT_LEN: u64 = 64 << 20;

/// Names that are looked at to find out how all of them are encoded.
const MAX_SAMPLE_LEN: usize = 4 << 20;

/// Where the bytes of an archive come from.
#[derive(Clone)]
pub(crate) enum Input {
    Plain(SharedSource),
    Compressed(Arc<Unpacked>),
}

impl Input {
    /// `codec` says how the source is compressed, if at all.
    pub fn new(
        source: SharedSource,
        codec: Option<Codec>,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Input {
        match codec {
            Some(codec) => Self::behind(source, 0, codec, options, ctx),
            None => Input::Plain(source),
        }
    }

    /// Only what follows after `plain_len` bytes is compressed.
    pub fn behind(
        source: SharedSource,
        plain_len: u64,
        codec: Codec,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Input {
        let decoding = Decoding {
            limits: *ctx.limits(),
            threads: ctx.threads(),
            lenient: options.lenient,
        };
        let unpacked = Unpacked::behind(source, plain_len, codec, decoding);
        Input::Compressed(Arc::new(unpacked))
    }

    pub fn source(&self) -> SharedSource {
        match self {
            Input::Plain(source) => Arc::clone(source),
            Input::Compressed(unpacked) => Arc::clone(unpacked) as _,
        }
    }

    /// The same bytes, to be read independently.
    fn restarted(&self) -> Input {
        match self {
            Input::Plain(source) => Input::Plain(Arc::clone(source)),
            Input::Compressed(unpacked) => Input::Compressed(Arc::new(unpacked.restarted())),
        }
    }

    /// Whether something is missing between `from` and `to`. Returns the place.
    fn gap_between(&self, from: u64, to: u64) -> Option<u64> {
        match self {
            Input::Plain(_) => None,
            Input::Compressed(unpacked) => unpacked.gap_between(from, to),
        }
    }

    /// Whether something is known to be missing in this part or directly in front of it.
    fn has_gap(&self, range: Range<u64>) -> bool {
        matches!(self, Input::Compressed(unpacked) if unpacked.has_gap(range))
    }

    /// How the bytes are compressed, for display.
    pub fn method(&self) -> Option<&'static str> {
        match self {
            Input::Plain(_) => None,
            Input::Compressed(unpacked) => Some(unpacked.codec().method()),
        }
    }

    /// Say how far the archive has been read.
    pub fn report(&self, position: u64, ctx: &Ctx) {
        match self {
            Input::Plain(_) => ctx.set_input_done(position),
            Input::Compressed(unpacked) => unpacked.report(ctx),
        }
    }

    /// Content that also says how far the archive has been read.
    pub fn reporting<'a>(&'a self, content: impl Read + 'a, ctx: &'a Ctx) -> Box<dyn Read + 'a> {
        match self {
            Input::Plain(_) => Box::new(content),
            Input::Compressed(unpacked) => Box::new(unpacked.reporting(content, ctx)),
        }
    }

    /// Read what is behind the end of the archive, which also verifies the checksums at the
    /// end of a stream. Returns whether there is anything but zeros.
    pub fn drain(&self, at: u64, ctx: &Ctx) -> Result<bool> {
        match self {
            Input::Plain(source) => {
                let trailer = source.read_up_to_at(at, MAX_TRAILER_LEN)?;
                Ok(trailer.iter().any(|byte| *byte != 0))
            }
            Input::Compressed(unpacked) => unpacked.drain(at, ctx),
        }
    }
}

/// Bytes of a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Text {
    pub bytes: Vec<u8>,
    /// Whether it is certainly UTF-8.
    pub is_unicode: bool,
}

impl Text {
    /// Text that should be in UTF-8 but may be anything.
    pub fn declared(bytes: &[u8]) -> Text {
        Text {
            bytes: bytes.to_vec(),
            is_unicode: std::str::from_utf8(bytes).is_ok(),
        }
    }

    /// Text in an unknown encoding.
    pub fn raw(bytes: Vec<u8>) -> Text {
        Text {
            is_unicode: bytes.is_ascii(),
            bytes,
        }
    }
}

/// Where an entry is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place {
    /// Offset of the first header that belongs to it.
    pub start: u64,
    pub data: u64,
    pub stored: u64,
    /// Whether the content is just what is stored there.
    pub is_simple: bool,
}

/// A place in an archive that moves from one entry to the next.
pub(crate) struct Walker {
    input: Input,
    source: SharedSource,
    pub lenient: bool,
    /// Where to read next.
    pub at: u64,
    /// From where to search for the next entry in case of an error.
    search_from: u64,
    /// Nothing before this is searched again.
    searched: u64,
    content: Option<Content>,
    /// Whether the mark at the end of the archive has been reached.
    pub is_complete: bool,
    pub is_damaged: bool,
}

/// What is between two headers.
struct Content {
    start: u64,
    len: u64,
    /// Offset of the next header.
    end: u64,
}

impl Walker {
    pub fn new(input: &Input, lenient: bool, start: u64) -> Self {
        Walker {
            source: input.source(),
            input: input.clone(),
            lenient,
            at: start,
            search_from: start,
            searched: start,
            content: None,
            is_complete: false,
            is_damaged: false,
        }
    }

    /// Fill `buf` with what is here, without going on. Less comes back at the end.
    pub fn peek(&self, buf: &mut [u8]) -> Result<usize> {
        let mut len = 0;
        // Files do not accept impossible offsets.
        while len < buf.len() && self.at.saturating_add(len as u64) < self.source.size() {
            match self.source.read_at(self.at + len as u64, &mut buf[len..]) {
                Ok(0) => break,
                Ok(n) => len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(len)
    }

    /// Like [`Walker::peek`], at a place where a header is expected.
    pub fn peek_header(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.search_from = self.at;
        self.peek(buf)
    }

    /// Go on behind a header of `len` bytes. If the entry turns out to be damaged, the
    /// search for the next one starts within this one.
    pub fn accept_header(&mut self, len: u64) {
        self.search_from = self.at + 1;
        self.at = self.at.saturating_add(len);
    }

    /// Read `len` bytes that belong to a header and are filled up to a multiple of
    /// `align` bytes.
    pub fn read(&mut self, len: usize, align: u64) -> Result<Vec<u8>> {
        // Only the first one to read across a gap gets an error there.
        let end = self.at.saturating_add(len as u64);
        if self.input.has_gap(self.at..end) {
            return Err(Error::corrupt("something is missing in a header"));
        }
        let data = self.source.read_vec_at(self.at, len)?;
        self.at = filled_up(self.at, len as u64, align);
        Ok(data)
    }

    /// The content of an entry begins here. It is filled up to a multiple of `align`
    /// bytes, counted from here, as nothing need be aligned in a damaged archive.
    pub fn begin_content(&mut self, len: u64, align: u64) {
        self.content = Some(Content {
            start: self.at,
            len,
            end: filled_up(self.at, len, align),
        });
    }

    /// Go to the header behind the content of the latest entry.
    pub fn leave_content(&mut self) -> Result<()> {
        let Some(content) = &self.content else {
            return Ok(());
        };
        self.at = content.end;
        // Everything behind a gap is closer than it should be.
        if self.lenient
            && let Some(gap) = self.input.gap_between(content.start, content.end)
        {
            self.content = None;
            self.search_from = gap;
            return Err(Error::corrupt("something is missing in an entry"));
        }
        Ok(())
    }

    /// The mark at the end of the archive is here.
    pub fn complete(&mut self) {
        self.is_complete = true;
        self.content = None;
    }

    /// Fail if the source ends in the middle of the latest entry.
    pub fn check_content(&self) -> Result<()> {
        match &self.content {
            Some(content) if self.source.size() < content.start.saturating_add(content.len) => {
                Err(Error::truncated("the archive ends within a file"))
            }
            _ => Ok(()),
        }
    }

    /// Search for an intact header.
    fn search<S: Scan>(&mut self, ctx: &Ctx) -> Result<bool> {
        let start = self.search_from.max(self.searched);
        let source = Cancellable {
            source: self.source.cursor_at(start, u64::MAX),
            ctx,
        };
        let mut window = Window::new(source);
        let is_found = loop {
            match window.search(S::HEADER_LEN, S::is_header) {
                Ok(is_found) => break is_found,
                Err(e) if is_damage(&e) => {}
                Err(e) => return Err(e.into()),
            }
        };
        self.at = start + window.taken();
        self.searched = self.at + 1;
        self.content = None;
        self.is_complete &= !is_found;
        Ok(is_found)
    }
}

/// The end of `len` bytes at `start` with what fills them up to a multiple of `align`.
fn filled_up(start: u64, len: u64, align: u64) -> u64 {
    let len = len.checked_next_multiple_of(align);
    len.and_then(|len| start.checked_add(len))
        .unwrap_or(u64::MAX)
}

/// Reading stops when the operation is cancelled.
struct Cancellable<'a, R> {
    source: R,
    ctx: &'a Ctx,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ctx.check_cancelled()?;
        self.source.read(buf)
    }
}

/// How to read the entries of a format.
pub(crate) trait Scan: Sized {
    /// An entry with everything that is known about it.
    type Member;

    /// What [`Scan::is_header`] has to see.
    const HEADER_LEN: usize;

    /// Whether this is certainly the header of an entry. Used to find the next one in a
    /// damaged archive.
    fn is_header(bytes: &[u8]) -> bool;

    fn new(walker: Walker) -> Self;

    fn walker(&self) -> &Walker;

    fn walker_mut(&mut self) -> &mut Walker;

    /// Read the headers of the entry that begins here. Returns `None` at the end of the
    /// archive.
    fn member(&mut self, ctx: &Ctx) -> Result<Option<Self::Member>>;

    /// An entry that was held back until the end of the archive.
    fn held_back(&mut self) -> Option<Self::Member> {
        None
    }

    /// What kind of archive this is, judging by its first entry.
    fn variant(&self, first: &Self::Member) -> &'static str;

    /// A comment on the archive.
    fn comment(&self) -> Option<&[u8]> {
        None
    }

    fn place(member: &Self::Member) -> Place;

    /// The attributes of an entry. Its names are asked for separately.
    fn describe(member: &Self::Member) -> Entry;

    fn name(member: &Self::Member) -> &Text;

    /// What a link refers to.
    fn target(_member: &Self::Member) -> Option<&Text> {
        None
    }

    /// The content of an entry whose place is not simple.
    fn content(member: &Self::Member, source: SharedSource) -> Result<Box<dyn Read>>;

    /// An entry that can be copied into another archive as it is.
    fn raw(_input: &Input, _lenient: bool, _entry: &Entry, _place: Place) -> Option<RawEntry> {
        None
    }

    /// The next entry, or `None` at the end of the archive.
    fn next(&mut self, ctx: &Ctx) -> Result<Option<Self::Member>> {
        let mut result = match self.walker_mut().leave_content() {
            Ok(()) => self.member(ctx),
            Err(e) => Err(e),
        };
        loop {
            match result {
                Err(e) if self.walker().lenient && is_about_data(&e) => {
                    let walker = self.walker_mut();
                    // What follows the end of the archive need not be another one.
                    walker.is_damaged |= !walker.is_complete;
                    if !walker.search::<Self>(ctx)? {
                        return Ok(self.held_back());
                    }
                    result = self.member(ctx);
                }
                other => return other,
            }
        }
    }

    /// Read the headers of an entry again.
    fn again(input: &Input, lenient: bool, place: Place, ctx: &Ctx) -> Result<Self::Member> {
        let member = Self::new(Walker::new(input, lenient, place.start)).next(ctx)?;
        member.ok_or_else(|| Error::corrupt("the archive has changed"))
    }
}

pub(crate) struct SequenceReader<S> {
    input: Input,
    lenient: bool,
    encoding: NameEncoding,
    locale: Option<String>,
    info: ArchiveInfo,
    entries: Arc<Vec<Entry>>,
    places: Arc<Vec<Place>>,
    is_listed: bool,
    format: std::marker::PhantomData<fn() -> S>,
}

impl<S: Scan> SequenceReader<S> {
    /// Archives that are compressed are not listed yet.
    pub fn new(format: &str, input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let is_plain = matches!(input, Input::Plain(_));
        let mut reader = SequenceReader {
            input,
            lenient: options.lenient,
            encoding: options.encoding,
            locale: options.locale.clone(),
            info: ArchiveInfo {
                format: format.to_owned(),
                solid: !is_plain,
                ..ArchiveInfo::default()
            },
            entries: Arc::default(),
            places: Arc::default(),
            is_listed: false,
            format: std::marker::PhantomData,
        };
        if is_plain {
            reader.walk(ctx, None)?;
        }
        Ok(reader)
    }

    /// Go through the whole archive and make the list of entries. If there is a sink, it
    /// gets their content at the same time.
    fn walk(&mut self, ctx: &Ctx, mut sink: Option<&mut dyn EntrySink>) -> Result<()> {
        let mut scanner = S::new(Walker::new(&self.input, self.lenient, 0));
        let mut entries: Vec<Entry> = Vec::new();
        let mut places = Vec::new();
        // Entries whose names may be in any encoding, with the targets of links.
        let mut unsure: Vec<(usize, Option<Vec<u8>>)> = Vec::new();
        // What symbolic links refer to. Like files, they can have several names.
        let mut symlinks: HashMap<Vec<u8>, Text> = HashMap::new();
        let mut decoder = match self.encoding {
            NameEncoding::Fixed(_) => Some(NameDecoder::new([], self.encoding, None)),
            NameEncoding::Auto => None,
        };
        let mut is_stopped = false;
        let mut text_len = 0;
        let mut nameless = 0;
        let result = loop {
            let member = match scanner.next(ctx) {
                Ok(Some(member)) => member,
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            };
            if entries.is_empty() {
                self.info.variant = Some(scanner.variant(&member).to_owned());
            }
            let place = S::place(&member);
            self.input.report(place.data, ctx);
            let name = S::name(&member);
            let (path, was_folder) = clean(&name.bytes);
            if path.is_empty() {
                // This is the folder that was packed, as in `tar cf archive.tar .`
                let is_folder = was_folder || S::describe(&member).meta.kind.is_dir();
                nameless += usize::from(!is_folder);
                continue;
            }
            if let Err(e) = ctx.limits().check_entries(entries.len() as u64 + 1) {
                break Err(e);
            }
            let mut entry = S::describe(&member);
            entry.index = entries.len();
            // Unix version 7 marked folders only by their names.
            if was_folder && entry.is_file() {
                entry.meta.kind = EntryKind::Directory;
                entry.size = None;
            }
            entry.method = self
                .input
                .method()
                .filter(|_| entry.is_file())
                .map(str::to_owned);
            if let Input::Plain(_) = &self.input {
                entry.packed_size = Some(place.stored);
            }
            entry.path = String::from_utf8_lossy(path).into_owned();
            entry.raw_path = (!name.is_unicode).then(|| path.to_vec());
            let mut target = S::target(&member).cloned();
            if let (EntryKind::Hardlink { .. }, Some(meant)) = (&entry.meta.kind, &mut target) {
                // This is a name in the archive.
                meant.bytes = clean(&meant.bytes).0.to_vec();
                if let Some(same) = symlinks.get(&meant.bytes) {
                    entry.meta.kind = EntryKind::Symlink {
                        target: String::new(),
                    };
                    target = Some(same.clone());
                }
            }
            // A later entry takes the place of an earlier one with the same name.
            match (&entry.meta.kind, &target) {
                (EntryKind::Symlink { .. }, Some(target)) => {
                    symlinks.insert(path.to_vec(), target.clone());
                }
                _ if symlinks.is_empty() => {}
                _ => drop(symlinks.remove(path)),
            }
            let mut raw_target = None;
            if let Some(target) = target {
                let text = String::from_utf8_lossy(&target.bytes).into_owned();
                set_target(&mut entry, text);
                raw_target = (!target.is_unicode).then_some(target.bytes);
            }
            let is_unsure = entry.raw_path.is_some() || raw_target.is_some();
            text_len += len_of_texts(&entry) + raw_target.as_ref().map_or(0, Vec::len) as u64;
            let max_text_len = EXTRA_TEXT_LEN + TEXT_LEN * (entries.len() as u64 + 1);
            if ctx.limits().max_entries.is_some() && text_len > max_text_len {
                break Err(Error::limit(
                    "the names in the archive need too much memory",
                ));
            }
            places.push(place);
            let Some(sink) = &mut sink else {
                if is_unsure {
                    unsure.push((entry.index, raw_target));
                }
                entries.push(entry);
                continue;
            };
            if is_unsure {
                let is_utf8 = |raw: &Option<Vec<u8>>| {
                    raw.as_ref()
                        .is_none_or(|raw| std::str::from_utf8(raw).is_ok())
                };
                // Names that look like UTF-8 hardly ever are something else.
                if decoder.is_some() || !is_utf8(&entry.raw_path) || !is_utf8(&raw_target) {
                    let decoder = *decoder.get_or_insert_with(|| self.choose_decoder(ctx));
                    decode(&mut entry, raw_target.as_deref(), decoder);
                }
            }
            let content = self.content(&entry, place, Some(&member), ctx);
            let flow = deliver(&mut **sink, &entry, content);
            entries.push(entry);
            match flow {
                Ok(Flow::Continue) => {}
                Ok(Flow::Stop) => {
                    is_stopped = true;
                    break Ok(());
                }
                Err(e) => break Err(e),
            }
        };
        if sink.is_none() && !unsure.is_empty() {
            // All of them together tell what the encoding is.
            let names = unsure.iter().flat_map(|(index, target)| {
                let path = entries
                    .get(*index)
                    .and_then(|entry| entry.raw_path.as_deref());
                path.into_iter().chain(target.as_deref())
            });
            let found = NameDecoder::new(names, self.encoding, self.locale.as_deref());
            for (index, target) in &unsure {
                if let Some(entry) = entries.get_mut(*index) {
                    decode(entry, target.as_deref(), found);
                }
            }
            decoder = Some(found);
        }
        let is_any_unsure = entries.iter().any(|entry| entry.raw_path.is_some());
        self.info.name_encoding = decoder
            .map(NameDecoder::code_page)
            .filter(|page| *page != CodePage::UTF_8 && is_any_unsure)
            .map(CodePage::label);
        self.entries = Arc::new(entries);
        self.places = Arc::new(places);
        result?;
        if is_stopped {
            return Ok(());
        }
        self.info.comment = scanner
            .comment()
            .map(|text| String::from_utf8_lossy(text).into_owned())
            .filter(|text| !text.is_empty());
        if !scanner.walker().is_complete {
            // Some programs forget the mark. But a file that was cut between two entries
            // looks the same.
            let message = "the archive has no end mark, so there may have been more files";
            ctx.warn("missing_end", message, None);
        }
        if nameless > 0 {
            let message = format!("files without a name were left out: {nameless}");
            ctx.warn("hidden_data", message, None);
        }
        self.info.trailing_data = self.input.drain(scanner.walker().at, ctx)?;
        if self.info.trailing_data {
            ctx.warn(
                "trailing_data",
                "there is something behind the end of the archive",
                None,
            );
        }
        self.info.trailing_data |=
            matches!(&self.input, Input::Compressed(unpacked) if unpacked.has_rest());
        self.info.damaged = scanner.walker().is_damaged
            || matches!(&self.input, Input::Compressed(unpacked) if unpacked.is_damaged());
        self.is_listed = true;
        Ok(())
    }

    /// Find out how names are encoded while the content is being read. As names cannot be
    /// changed after an entry has been delivered, all of them have to be collected first.
    fn choose_decoder(&self, ctx: &Ctx) -> NameDecoder {
        let mut scanner = S::new(Walker::new(&self.input.restarted(), self.lenient, 0));
        let mut names = Vec::new();
        let mut len = 0;
        // Errors are found again when the entries are read.
        while len < MAX_SAMPLE_LEN
            && let Ok(Some(member)) = scanner.next(ctx)
        {
            for text in [Some(S::name(&member)), S::target(&member)]
                .into_iter()
                .flatten()
            {
                if !text.is_unicode {
                    len += text.bytes.len();
                    names.push(text.bytes.clone());
                }
            }
        }
        let names = names.iter().map(|name| &name[..]);
        NameDecoder::new(names, self.encoding, self.locale.as_deref())
    }

    /// The content of an entry. Its headers are read again if they are needed.
    fn content<'a>(
        &'a self,
        entry: &Entry,
        place: Place,
        member: Option<&S::Member>,
        ctx: &'a Ctx,
    ) -> Result<Box<dyn Read + 'a>> {
        if !entry.is_file() {
            return Ok(Box::new(io::empty()));
        }
        let source = self.input.source();
        let content: Box<dyn Read> = match member {
            _ if place.is_simple => Box::new(source.cursor_at(place.data, place.stored)),
            Some(member) => S::content(member, source)?,
            None => {
                let member = S::again(&self.input, self.lenient, place, ctx)?;
                S::content(&member, source)?
            }
        };
        let content = VerifyingReader::new(content, entry.size, None);
        Ok(self.input.reporting(content, ctx))
    }
}

/// Remove what does not belong to a name. Returns whether it ended with a slash.
pub(crate) fn clean(mut name: &[u8]) -> (&[u8], bool) {
    let is_folder = name.ends_with(b"/");
    while let [rest @ .., b'/'] = name {
        name = rest;
    }
    while let [b'.', b'/', rest @ ..] = name {
        name = rest;
        while let [b'/', rest @ ..] = name {
            name = rest;
        }
    }
    if name == b"." {
        (b"", true)
    } else {
        (name, is_folder)
    }
}

/// Memory for the texts of an entry, in bytes.
fn len_of_texts(entry: &Entry) -> u64 {
    let target = match &entry.meta.kind {
        // Links may be needed again for others.
        EntryKind::Symlink { target } => 2 * target.len(),
        EntryKind::Hardlink { target } => target.len(),
        _ => 0,
    };
    let raw_path = entry.raw_path.as_ref().map_or(0, Vec::len);
    let len = |text: &Option<String>| text.as_ref().map_or(0, String::len);
    let owner = len(&entry.meta.user) + len(&entry.meta.group);
    (entry.path.len() + raw_path + target + owner) as u64
}

/// Set names that are not certainly in UTF-8.
fn decode(entry: &mut Entry, target: Option<&[u8]>, decoder: NameDecoder) {
    if let Some(raw) = &entry.raw_path {
        entry.path = decoder.decode(raw);
    }
    if let Some(raw) = target {
        set_target(entry, decoder.decode(raw));
    }
}

fn set_target(entry: &mut Entry, text: String) {
    if let EntryKind::Symlink { target } | EntryKind::Hardlink { target } = &mut entry.meta.kind {
        *target = text;
    }
}

impl<S: Scan + 'static> ArchiveReader for SequenceReader<S> {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn is_listed(&self) -> bool {
        self.is_listed
    }

    fn list(&mut self, ctx: &Ctx) -> Result<()> {
        if self.is_listed {
            return Ok(());
        }
        self.walk(ctx, None)
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        if !self.is_listed {
            return self.walk(ctx, Some(sink));
        }
        for (entry, place) in self.entries.iter().zip(&*self.places) {
            if selection.is_done_before(entry.index) {
                break;
            }
            if !selection.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            let content = self.content(entry, *place, None, ctx);
            if deliver(sink, entry, content)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        let Input::Plain(_) = &self.input else {
            return None;
        };
        self.is_listed.then(|| {
            Box::new(SequenceReader::<S> {
                input: self.input.clone(),
                lenient: self.lenient,
                encoding: self.encoding,
                locale: self.locale.clone(),
                info: self.info.clone(),
                entries: Arc::clone(&self.entries),
                places: Arc::clone(&self.places),
                is_listed: true,
                format: std::marker::PhantomData,
            }) as _
        })
    }

    fn block(&self, index: usize) -> usize {
        match &self.input {
            Input::Plain(_) => index,
            Input::Compressed(_) => 0,
        }
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        for (entry, place) in self.entries.iter().zip(&*self.places) {
            if !keep.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            // Either all entries can be taken over or none.
            let Some(raw) = S::raw(&self.input, self.lenient, entry, *place) else {
                return Ok(keep.clone());
            };
            sink(entry, raw)?;
        }
        Ok(Selection::Indices(Default::default()))
    }
}
