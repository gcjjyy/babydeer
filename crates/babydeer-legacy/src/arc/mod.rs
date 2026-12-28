//! ARC, the most common format of the years before ZIP, and PAK, which has the same
//! layout. Made by ARC, PKARC and PKPAK, PAK, and Spark on RISC OS.
//!
//! An archive is a sequence of members, each with a small header (see [`header`]) and
//! ends with a header without anything but the number 0. Behind it PAK stores comments
//! and folders. ARC 6 stores folders as members that contain another archive.
//!
//! | method | name      | data                                                      |
//! |--------|-----------|-----------------------------------------------------------|
//! | 1, 2   | stored    |                                                           |
//! | 3      | packed    | runs of equal bytes shortened ("RLE")                     |
//! | 4      | squeezed  | RLE, then one Huffman code                                |
//! | 5      | crunched  | LZW with 12 bits                                          |
//! | 6, 7   | crunched  | RLE, then LZW with 12 bits                                |
//! | 8      | crunched  | RLE, then LZW with 9 to 12 bits like that of `compress`   |
//! | 9      | squashed  | LZW with 9 to 13 bits like that of `compress`             |
//! | 10     | crushed   | PAK: RLE, then LZW whose table keeps changing             |
//! | 10     | trimmed   | ARC 7: RLE, then an adaptive Huffman code; not supported  |
//! | 11     | distilled | PAK: Huffman codes and copies                             |
//! | 127    | compressed | Spark: LZW like that of `compress`                       |
//!
//! With a password the packed data is combined with the letters of the password by
//! exclusive or. No flag tells that this was done, but many methods begin with
//! something that is known.
//!
//! Sources: "ARC-FILE.INF" by Keith Petersen (1986) and deark by Jason Summers
//! (<https://github.com/jsummers/deark>), MIT.

mod codecs;
mod header;

use std::{
    io::{self, Read},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use babydeer_codecs::crc16::Crc16Reader;
use babydeer_core::{
    charset::NameDecoder,
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, EntryKind, Metadata},
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    password::{Password, Passwords},
    reader::ArchiveReader,
    source::{SharedSource, SourceExt},
};
use zeroize::Zeroizing;

use self::{
    codecs::{Crushed, Distilled, Hash, MAX_NODES, MAX_TREE, OldCrunched, Squeezed},
    header::{Header, MARK, Record, kind},
};
use crate::{
    members::{MemberReader, Members},
    peek::Peeker,
    sample::is_readable,
    scan::{self, Budget, Signature},
    unpack::{Lzw, LzwFormat, Rle90, Unpacked, next_byte},
};

static FORMAT: FormatInfo = FormatInfo {
    id: "arc",
    name: "ARC",
    extensions: &["arc", "ark", "pak"],
    mime_types: &["application/x-arc"],
    write: None,
};

/// Folders in folders beyond this are not opened.
const MAX_DEPTH: usize = 24;

/// Larger files are not unpacked only to find out whether they are encrypted.
const MAX_SAMPLE: u32 = 1 << 20;

#[derive(Debug)]
pub(crate) struct ArcFormat;

impl FormatHandler for ArcFormat {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        if !matches!(probe.head, [MARK, method, ..] if *method > 0) {
            return None;
        }
        // One byte is not much of a signature, so the next header has to be there.
        let mut file = Peeker::new(Arc::clone(probe.source));
        let first = first_member(&mut file, 0)?;
        let has_name = probe.has_extension(FORMAT.extensions);
        if first.end() > probe.source.size() {
            // The rest may have got lost, but in a text no name of a file ends here.
            let is_likely = has_name && (1..=12).contains(&first.name.len());
            return is_likely.then_some((&FORMAT, Confidence::WEAK));
        }
        let next = header::read(&mut file, first.end());
        match next {
            Ok(_) if has_name => Some((&FORMAT, Confidence::CERTAIN)),
            Ok(_) => Some((&FORMAT, Confidence::STRONG)),
            Err(_) if has_name => Some((&FORMAT, Confidence::WEAK)),
            Err(_) => None,
        }
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        open(input, options, ctx)
    }
}

/// The header at an offset, if there is no doubt that it is one.
fn first_member(file: &mut Peeker, offset: u64) -> Option<Header> {
    match header::read(file, offset) {
        Ok(Record::Member(header))
            if header.name.iter().all(|&c| c >= b' ')
                && (header.method != 2 || header.packed_size == header.size) =>
        {
            Some(header)
        }
        _ => None,
    }
}

#[derive(Debug)]
struct Member {
    header: Header,
    /// The folders around it, each with a slash behind it.
    folder: Vec<u8>,
}

impl Member {
    fn path(&self) -> Vec<u8> {
        [&self.folder[..], &self.header.name].concat()
    }

    fn is_folder(&self) -> bool {
        self.header.method == kind::FOLDER
    }
}

/// What is found while going through an archive.
struct Listing<'a> {
    file: Peeker,
    lenient: bool,
    ctx: &'a Ctx,
    budget: Budget,
    members: Vec<Member>,
    /// Records that only ARC 6 and later write.
    is_new: bool,
    damaged: bool,
}

impl Listing<'_> {
    fn tolerate(&mut self, problem: Error) -> Result<()> {
        if !self.lenient {
            return Err(problem);
        }
        self.damaged = true;
        Ok(())
    }

    /// Read all members, also those in folders. Returns where the archive ends.
    fn read(&mut self) -> Result<u64> {
        let size = self.file.source().size();
        let mut at = 0;
        // The folders that are open: where they end, and the path in front of them.
        let mut folders: Vec<(u64, usize)> = Vec::new();
        let mut path = Vec::new();
        loop {
            self.ctx.check_cancelled()?;
            if let Some(&(end, len)) = folders.last()
                && at >= end
            {
                folders.pop();
                path.truncate(len);
                continue;
            }
            let problem = match header::read(&mut self.file, at) {
                Ok(Record::End) => match folders.pop() {
                    Some((end, len)) => {
                        at = end;
                        path.truncate(len);
                        continue;
                    }
                    None => return Ok(at + 2),
                },
                Ok(Record::Member(header)) => {
                    at = header.end();
                    if at > size {
                        self.tolerate(Error::truncated("the data of the last file is incomplete"))?;
                        at = size;
                    }
                    // Without this, what follows could be read again and again.
                    if let Some(&(end, _)) = folders.last()
                        && at > end
                    {
                        self.tolerate(Error::corrupt("a file is larger than its folder"))?;
                        at = end;
                    }
                    self.is_new |= kind::INFO.contains(&header.method);
                    if kind::INFO.contains(&header.method) {
                        continue;
                    }
                    let start = header.data;
                    let member = Member {
                        header,
                        folder: path.clone(),
                    };
                    if member.is_folder() {
                        self.is_new = true;
                        if folders.len() >= MAX_DEPTH {
                            return Err(Error::limit("too many folders inside each other"));
                        }
                        folders.push((at, path.len()));
                        path.extend(&member.header.name);
                        path.push(b'/');
                        at = start;
                    }
                    self.members.push(member);
                    self.ctx.limits().check_entries(self.members.len() as u64)?;
                    continue;
                }
                Err(e) => e,
            };
            self.tolerate(problem)?;
            // Not all of the last file may be there, so search from its start.
            let from = self.members.last().map_or(0, |last| last.header.data);
            let from = if from < at { from } else { at };
            let signature = Signature {
                len: 2,
                is_candidate: |bytes| bytes[0] == MARK && matches!(bytes[1], 1..=11),
            };
            let found = scan::find(
                &mut self.file,
                from..size,
                &signature,
                &mut self.budget,
                self.ctx,
                |file, at| {
                    let header = first_member(file, at);
                    header.is_some_and(|header| header::read(file, header.end()).is_ok())
                },
            )?;
            match found {
                Some(found) => at = found,
                None => return Ok(size),
            }
        }
    }
}

struct Data {
    source: SharedSource,
    members: Vec<Member>,
    /// Method 10 is that of ARC 7 and not that of PAK.
    is_trimmed: bool,
    path: Option<PathBuf>,
    passwords: Arc<Passwords>,
    /// Number of the file that tells right passwords from wrong ones, if the archive is
    /// encrypted.
    sample: Option<usize>,
    /// The password that was found to be right.
    password: OnceLock<Zeroizing<Vec<u8>>>,
}

fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Box<dyn ArchiveReader>> {
    let size = input.source.size();
    let mut listing = Listing {
        file: Peeker::new(Arc::clone(&input.source)),
        lenient: options.lenient,
        ctx,
        budget: Budget::new(size),
        members: Vec::new(),
        is_new: false,
        damaged: false,
    };
    let end = listing.read()?;
    let trailer = header::read_trailer(&mut listing.file, end);
    let (mut members, damaged) = (listing.members, listing.damaged);

    // Only PAK has a trailer, and it has no folders of the other kind.
    if !listing.is_new {
        for (number, folder) in &trailer.folders {
            if let Some(member) = members.get_mut(*number)
                && !folder.is_empty()
            {
                member.folder.clone_from(folder);
                if !matches!(folder.last(), Some(b'/' | b'\\')) {
                    member.folder.push(b'\\');
                }
            }
        }
    }
    let mut comments = vec![None; members.len()];
    for (number, comment) in &trailer.comments {
        if let Some(place) = comments.get_mut(*number) {
            *place = Some(comment);
        }
    }

    let paths: Vec<_> = members.iter().map(Member::path).collect();
    let texts = paths.iter().chain(comments.iter().copied().flatten());
    let texts = texts.chain(&trailer.comment).map(Vec::as_slice);
    let names = NameDecoder::new(texts, options.encoding, options.locale.as_deref());
    let text = |bytes: &Vec<u8>| (!bytes.is_empty()).then(|| names.decode(bytes));

    let mut data = Data {
        source: input.source,
        members,
        is_trimmed: listing.is_new,
        path: input.path,
        passwords: Arc::clone(&options.passwords),
        sample: None,
        password: OnceLock::new(),
    };
    data.sample = data.encrypted_sample(ctx)?;
    let encrypted = data.sample.is_some();

    let mut entries = Vec::with_capacity(data.members.len());
    for ((member, path), comment) in data.members.iter().zip(paths).zip(comments) {
        let header = &member.header;
        let is_file = !member.is_folder();
        entries.push(Entry {
            index: entries.len(),
            path: names.decode_windows_path(&path),
            meta: Metadata {
                kind: if is_file {
                    EntryKind::File
                } else {
                    EntryKind::Directory
                },
                modified: header.modified,
                comment: comment.and_then(text),
                ..Metadata::default()
            },
            size: Some(if is_file { header.size.into() } else { 0 }),
            packed_size: Some(if is_file {
                header.packed_size.into()
            } else {
                0
            }),
            method: is_file.then(|| method_name(header.method, listing.is_new)),
            encrypted: is_file && encrypted && header.size > 0,
            raw_path: (!path.is_ascii()).then_some(path),
            ..Entry::default()
        });
    }
    let info = ArchiveInfo {
        variant: trailer.exists.then(|| "PAK".into()),
        comment: trailer.comment.as_ref().and_then(text),
        encrypted,
        name_encoding: entries
            .iter()
            .any(|entry| entry.raw_path.is_some())
            .then(|| names.code_page().label()),
        damaged,
        ..ArchiveInfo::default()
    };
    Ok(Box::new(MemberReader::new(info, entries, data)))
}

fn method_name(method: u8, is_new: bool) -> String {
    match method {
        1 | 2 => "Store",
        3 => "Pack",
        4 => "Squeeze",
        5..=8 => "Crunch",
        9 => "Squash",
        10 if is_new => "Trim",
        10 => "Crush",
        11 => "Distill",
        0x7f => "Compress",
        other => return format!("Method {other}"),
    }
    .into()
}

/// Whether the first bytes of packed data are impossible, `None` if they do not tell.
fn looks_encrypted(source: &SharedSource, header: &Header) -> Option<bool> {
    if header.packed_size < 3 || header.size == 0 {
        return None;
    }
    let mut start = [0; 3];
    source.read_exact_at(header.data, &mut start).ok()?;
    let number = u32::from(u16::from_le_bytes([start[0], start[1]]));
    match header.method {
        4 => Some(number > MAX_NODES),
        // The programs never use anything else than 12 here.
        8 => Some(!(9..=13).contains(&start[0])),
        11 => Some(!(2..=MAX_TREE).contains(&number) || number % 2 != 0),
        _ => None,
    }
}

/// Combines data with a password that is repeated over and over.
struct Xor<R> {
    input: R,
    password: Zeroizing<Vec<u8>>,
    at: usize,
}

impl<R: Read> Read for Xor<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        for byte in &mut buf[..n] {
            *byte ^= self.password[self.at];
            self.at = (self.at + 1) % self.password.len();
        }
        Ok(n)
    }
}

impl Data {
    /// Find out whether the files are encrypted, for which there is no flag. Returns the
    /// file that is used for checking passwords.
    fn encrypted_sample(&self, ctx: &Ctx) -> Result<Option<usize>> {
        let mut telling = None;
        for (i, member) in self.members.iter().enumerate() {
            match looks_encrypted(&self.source, &member.header) {
                Some(false) => return Ok(None),
                Some(true) => {
                    let size = member.header.size;
                    if telling.is_none_or(|(least, _)| size < least) {
                        telling = Some((size, i));
                    }
                }
                None => {}
            }
        }
        if let Some((_, sample)) = telling {
            return Ok(Some(sample));
        }

        // The other methods show it only by their checksums. One wrong checksum can as well
        // be damage, unless a password makes it right.
        let mut files: Vec<_> = (0..self.members.len())
            .filter(|&i| {
                let header = &self.members[i].header;
                let is_known = matches!(header.method, 1..=9 | 0x7f);
                let is_small = header.packed_size <= MAX_SAMPLE && header.size <= MAX_SAMPLE * 16;
                is_known && is_small && header.packed_size > 0 && header.size > 0
            })
            .collect();
        // With tiny files only the first letters of a password would be checked.
        files.sort_by_key(|&i| {
            let size = self.members[i].header.packed_size;
            (size < 16, size)
        });
        files.truncate(3);
        for &i in &files {
            if self.is_right(i, &[], ctx)? {
                return Ok(None);
            }
        }
        let Some(&sample) = files.first() else {
            return Ok(None);
        };
        if files.len() > 1 {
            return Ok(Some(sample));
        }
        let Some(password) = self.passwords.current() else {
            return Ok(None);
        };
        let is_encrypted = self.right_bytes(sample, &password, ctx)?.is_some();
        Ok(is_encrypted.then_some(sample))
    }

    /// Whether a file can be unpacked with a password.
    fn is_right(&self, sample: usize, password: &[u8], ctx: &Ctx) -> Result<bool> {
        let Some(member) = self.members.get(sample) else {
            return Ok(false);
        };
        match self.unpack(&member.header, password) {
            Ok(data) => is_readable(data, ctx),
            Err(_) => Ok(false),
        }
    }

    /// The bytes that a password stands for, if it is right.
    fn right_bytes(
        &self,
        sample: usize,
        password: &Password,
        ctx: &Ctx,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let mut candidates = password.legacy_byte_candidates();
        // MS-DOS programs often got their command line in capital letters.
        candidates.push(Zeroizing::new(password.as_bytes().to_ascii_uppercase()));
        for bytes in candidates {
            if !bytes.is_empty() && self.is_right(sample, &bytes, ctx)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    fn unpack(&self, header: &Header, password: &[u8]) -> Result<Box<dyn Read>> {
        let packed = self
            .source
            .cursor_at(header.data, header.packed_size.into());
        let mut packed: Box<dyn Read> = if password.is_empty() {
            Box::new(packed)
        } else {
            Box::new(Xor {
                input: packed,
                password: Zeroizing::new(password.to_vec()),
                at: 0,
            })
        };
        let compressed = |max_bits| LzwFormat {
            max_bits,
            has_end: false,
            in_groups: true,
        };
        let mut size_of_codes = || -> Result<u32> {
            match next_byte(&mut packed)?.map(|byte| byte & 31) {
                Some(bits @ 9..=15) => Ok(bits.into()),
                Some(_) => Err(Error::corrupt("the packed data has codes of invalid size")),
                None => Ok(9),
            }
        };
        let unpacked: Box<dyn Read> = match header.method {
            1 | 2 => packed,
            3 => runs(packed),
            4 if header.packed_size == 0 => packed,
            4 => runs(Unpacked::new(Squeezed::new(packed)?)),
            5 => Box::new(Unpacked::new(OldCrunched::new(packed, Hash::MidSquare))),
            6 => runs(Unpacked::new(OldCrunched::new(packed, Hash::MidSquare))),
            7 => runs(Unpacked::new(OldCrunched::new(packed, Hash::Product))),
            8 => {
                let format = compressed(size_of_codes()?);
                runs(Unpacked::new(Lzw::new(packed, format)))
            }
            9 => Box::new(Unpacked::new(Lzw::new(packed, compressed(13)))),
            10 if !self.is_trimmed => runs(Unpacked::new(Crushed::new(packed))),
            11 => Box::new(Unpacked::new(Distilled::new(packed)?)),
            0x7f => {
                let format = compressed(size_of_codes()?);
                Box::new(Unpacked::new(Lzw::new(packed, format)))
            }
            other => {
                let name = method_name(other, self.is_trimmed);
                let message = format!("the compression method \"{name}\" of ARC is not supported");
                return Err(Error::unsupported_method(message));
            }
        };
        // Some programs leave a few bits more than there should be.
        let size = u64::from(header.size);
        let unpacked = unpacked.take(size);
        Ok(Box::new(Crc16Reader::new(unpacked, size, Some(header.crc))))
    }

    /// The password, found out by unpacking a small file.
    fn password(&self, entry: &Entry, ctx: &Ctx) -> Result<&[u8]> {
        if let Some(password) = self.password.get() {
            return Ok(password);
        }
        let Some(sample) = self.sample else {
            return Ok(&[]);
        };
        let archive = self.path.as_deref();
        let password = self
            .passwords
            .unlock(archive, Some(&entry.path), |password| {
                self.right_bytes(sample, password, ctx)
            })?;
        Ok(self.password.get_or_init(|| password))
    }
}

fn runs(input: impl Read + 'static) -> Box<dyn Read> {
    Box::new(Unpacked::new(Rle90::new(input)))
}

impl Members for Data {
    fn open<'a>(&'a self, entry: &Entry, ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>> {
        let Some(member) = self.members.get(entry.index) else {
            return Err(Error::internal("an entry without a member"));
        };
        let password = if entry.encrypted {
            self.password(entry, ctx)?
        } else {
            &[]
        };
        self.unpack(&member.header, password)
    }
}
