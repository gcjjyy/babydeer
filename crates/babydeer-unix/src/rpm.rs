//! RPM packages.
//!
//! All numbers are big-endian. A package has four parts:
//!
//! 1. The lead of 96 bytes. Only its signature and the kind of package are of use.
//! 2. A [header](header) with signatures and checksums, filled up to a multiple of 8 bytes.
//! 3. A header with everything about the package and its files.
//! 4. The payload: the content of the files as a [`cpio`](crate::cpio) archive in a
//!    compressed stream.
//!
//! All attributes come from the header, so listing a package does not need the payload.
//! The entries in there belong to the files with the same names. In version 6 of the
//! format, and if a file is larger than 4 GB, they have nothing but the number of the file
//! in the header.
//!
//! All names of a file have the same number and device, and the last one of them in the
//! header has the content.

mod header;

use std::{
    collections::{BTreeSet, HashMap},
    io::{self, Read},
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Metadata, Result,
    charset::{CodePage, NameDecoder},
    format::OpenOptions,
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
    time,
};
use sha2::digest::DynDigest;

use crate::{
    codec::Codec,
    cpio,
    sequence::{Input, Scan, Text, Walker, clean},
};

use header::{Header, tag};

pub(crate) const MAGIC: &[u8; 4] = b"\xed\xab\xee\xdb";
const LEAD_LEN: u64 = 96;

/// Marks files that are only mentioned but not contained.
const GHOST: u64 = 1 << 6;

/// All paths together must not be longer than this. Many files can share the name of a
/// folder, so a small package could make them very large.
const MAX_PATHS_LEN: u64 = 64 << 20;

pub(crate) struct RpmReader {
    payload: Payload,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    files: Vec<File>,
    lenient: bool,
}

enum Payload {
    Archive {
        input: Input,
        /// How much content there is for each file.
        stored: Arc<Vec<u64>>,
    },
    /// Why it cannot be read.
    Unsupported(&'static str),
}

/// A file in the header.
#[derive(Debug, Clone, Default)]
struct File {
    /// Without a slash at the beginning.
    path: Vec<u8>,
    /// The entry that gets the content.
    entry: Option<usize>,
    digest: Option<Digest>,
}

/// The checksum of a file.
#[derive(Debug, Clone)]
struct Digest {
    algorithm: Algorithm,
    hex: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Algorithm {
    /// The numbers are those of OpenPGP.
    fn of(number: u64) -> Option<Algorithm> {
        Some(match number {
            // Nothing else was possible before there was a number.
            0 | 1 => Algorithm::Md5,
            2 => Algorithm::Sha1,
            8 => Algorithm::Sha256,
            9 => Algorithm::Sha384,
            10 => Algorithm::Sha512,
            _ => return None,
        })
    }

    fn hasher(self) -> Box<dyn DynDigest> {
        match self {
            Algorithm::Md5 => Box::new(md5::Md5::default()),
            Algorithm::Sha1 => Box::new(sha1::Sha1::default()),
            Algorithm::Sha256 => Box::new(sha2::Sha256::default()),
            Algorithm::Sha384 => Box::new(sha2::Sha384::default()),
            Algorithm::Sha512 => Box::new(sha2::Sha512::default()),
        }
    }
}

/// Compare a checksum with its hexadecimal digits.
fn is_equal(digest: &[u8], hex: &[u8]) -> bool {
    let digits = digest.iter().flat_map(|byte| [byte >> 4, byte & 15]);
    let expected = hex.iter().map(|digit| char::from(*digit).to_digit(16));
    expected.eq(digits.map(|digit| Some(digit.into())))
}

/// Compare the checksum of a header, if there is one that is not too old.
fn is_intact(header: &Header, signature: &Header) -> bool {
    let sums = [
        (tag::HEADER_SHA256, Algorithm::Sha256),
        (tag::HEADER_SHA1, Algorithm::Sha1),
    ];
    let mut sums = sums
        .into_iter()
        .filter_map(|(tag, algorithm)| Some((signature.text(tag)?, algorithm)));
    sums.next().is_none_or(|(hex, algorithm)| {
        let mut hasher = algorithm.hasher();
        hasher.update(header.bytes());
        is_equal(&hasher.finalize(), hex)
    })
}

/// A path as it is in an archive. Those in the header are absolute.
fn relative(path: &[u8]) -> &[u8] {
    let mut path = clean(path).0;
    while let [b'/', rest @ ..] = path {
        path = rest;
    }
    path
}

/// The paths of all files.
fn paths(header: &Header, ctx: &Ctx) -> Result<Vec<Vec<u8>>> {
    let mut parts: Vec<(&[u8], &[u8])> = Vec::new();
    if header.has(tag::NAMES) {
        let mut folders = Vec::new();
        for folder in header.texts(tag::FOLDERS) {
            ctx.limits().check_entries(folders.len() as u64 + 1)?;
            folders.push(folder);
        }
        let indices = header.numbers(tag::FOLDER_INDICES);
        for (name, index) in header.texts(tag::NAMES).zip(indices) {
            ctx.limits().check_entries(parts.len() as u64 + 1)?;
            let folder = usize::try_from(index).ok();
            let folder = folder.and_then(|index| folders.get(index));
            let folder = folder.ok_or_else(|| Error::corrupt("the folder of a file is missing"))?;
            parts.push((folder, name));
        }
    } else {
        for path in header.texts(tag::OLD_PATHS) {
            ctx.limits().check_entries(parts.len() as u64 + 1)?;
            parts.push((b"", path));
        }
    }
    let lens = parts.iter().map(|(folder, name)| folder.len() + name.len());
    if lens.map(|len| len as u64).sum::<u64>() > MAX_PATHS_LEN {
        return Err(Error::limit("the names of the files are too long"));
    }
    let paths = parts.iter().map(|(folder, name)| [*folder, *name].concat());
    Ok(paths.collect())
}

impl RpmReader {
    pub fn new(source: SharedSource, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let mut lead = [0; LEAD_LEN as usize];
        source.read_exact_at(0, &mut lead)?;
        if !lead.starts_with(MAGIC) {
            return Err(Error::corrupt("this is not the beginning of a package"));
        }
        let (signature, end) = Header::read(&source, LEAD_LEN)?;
        let (header, end) = Header::read(&source, end.next_multiple_of(8))?;
        let is_intact = is_intact(&header, &signature);
        if !is_intact && !options.lenient {
            return Err(Error::checksum(
                "the checksum of the header of the package is wrong",
            ));
        }

        let version = match header.number(tag::RPM_FORMAT) {
            Some(version) => version.to_string(),
            None if header.has(tag::IMMUTABLE) => "4".to_owned(),
            None => lead[4].to_string(),
        };
        let is_source = lead[7] == 1 || header.has(tag::SOURCE_PACKAGE);
        let mut reader = RpmReader {
            payload: Payload::Unsupported(""),
            info: ArchiveInfo {
                format: "rpm".to_owned(),
                variant: Some(match is_source {
                    true => format!("{version}, source"),
                    false => version,
                }),
                comment: facts(&header, is_source),
                solid: true,
                damaged: !is_intact,
                ..ArchiveInfo::default()
            },
            entries: Vec::new(),
            files: Vec::new(),
            lenient: options.lenient,
        };
        let stored = reader.list_files(&header, options, ctx)?;
        reader.payload = match header.text(tag::PAYLOAD_FORMAT) {
            None | Some(b"cpio") => {
                let len = source.size().saturating_sub(end);
                open_payload(source.slice(end, len)?, stored, options, ctx)?
            }
            Some(b"drpm") => {
                Payload::Unsupported("the package only has the differences to another one")
            }
            Some(_) => Payload::Unsupported("the files are in an unknown kind of archive"),
        };
        if let Payload::Archive { input, .. } = &reader.payload {
            for entry in reader.entries.iter_mut().filter(|entry| entry.is_file()) {
                entry.method = input.method().map(str::to_owned);
            }
        }
        Ok(reader)
    }

    /// Make entries of the files in the header. Returns how much content the payload has
    /// for each file.
    fn list_files(
        &mut self,
        header: &Header,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Vec<u64>> {
        let paths = paths(header, ctx)?;
        let count = paths.len();
        let numbers = |tag| header.numbers(tag).take(count).collect::<Vec<_>>();
        let mut sizes = numbers(tag::LONG_SIZES);
        if sizes.is_empty() {
            sizes = numbers(tag::SIZES);
        }
        let modes = numbers(tag::MODES);
        let flags = numbers(tag::FLAGS);
        let devices = numbers(tag::DEVICES);
        let inodes = numbers(tag::INODES);

        let size = |file: usize| sizes.get(file).copied().unwrap_or(0);
        let mode = |file: usize| modes.get(file).copied().unwrap_or(0) as u32;
        let is_ghost = |file: usize| flags.get(file).is_some_and(|flags| flags & GHOST != 0);
        let is_file = |file: usize| matches!(mode(file) & 0o170000, 0 | 0o100000);
        let id = |file: usize| Some((devices.get(file)?, inodes.get(file)?, size(file)));

        // For each file that has several names, the one with the content.
        let mut last_names = HashMap::new();
        for file in (0..count).filter(|file| is_file(*file) && !is_ghost(*file)) {
            if let Some(id) = id(file) {
                last_names.insert(id, file);
            }
        }
        let last_name = |file: usize| {
            let last = id(file).and_then(|id| last_names.get(&id));
            last.copied().filter(|_| is_file(file)).unwrap_or(file)
        };

        // The names of a file come together in the payload. The one with the content is
        // put in front of the others, so that these can refer to it.
        let mut order = Vec::with_capacity(count);
        let mut is_listed = vec![false; count];
        for file in (0..count).filter(|file| !is_ghost(*file)) {
            for file in [last_name(file), file] {
                if !is_listed[file] {
                    is_listed[file] = true;
                    order.push(file);
                }
            }
        }

        let texts = |tag| header.texts(tag).take(count).map(Text::declared);
        let names: Vec<Text> = paths.iter().map(|path| Text::declared(path)).collect();
        let targets: Vec<Text> = texts(tag::LINK_TARGETS).collect();
        let unsure = names.iter().chain(&targets).filter(|text| !text.is_unicode);
        let unsure: Vec<&[u8]> = unsure.map(|text| &text.bytes[..]).collect();
        let decoder = NameDecoder::new(
            unsure.iter().copied(),
            options.encoding,
            options.locale.as_deref(),
        );
        if !unsure.is_empty() && decoder.code_page() != CodePage::UTF_8 {
            self.info.name_encoding = Some(decoder.code_page().label());
        }
        let decode = |text: &Text, bytes: &[u8]| match text.is_unicode {
            true => String::from_utf8_lossy(bytes).into_owned(),
            false => decoder.decode(bytes),
        };
        let owned = |text: Text| String::from_utf8_lossy(&text.bytes).into_owned();
        let users: Vec<String> = texts(tag::USERS).map(owned).collect();
        let groups: Vec<String> = texts(tag::GROUPS).map(owned).collect();
        let times = numbers(tag::TIMES);

        let algorithm = Algorithm::of(header.number(tag::DIGEST_ALGORITHM).unwrap_or(0));
        let mut digests = header.texts(tag::DIGESTS);
        self.files = paths
            .iter()
            .map(|path| File {
                path: relative(path).to_vec(),
                entry: None,
                digest: digests.next().and_then(|hex| {
                    let hex = Some(hex.to_vec()).filter(|hex| !hex.is_empty())?;
                    let algorithm = algorithm?;
                    Some(Digest { algorithm, hex })
                }),
            })
            .collect();

        for file in order {
            let name = &names[file];
            let raw = relative(&name.bytes);
            // The root folder itself.
            if raw.is_empty() {
                continue;
            }
            let last = last_name(file);
            let kind = match mode(file) & 0o170000 {
                0 | 0o100000 if last != file => EntryKind::Hardlink {
                    target: decode(&names[last], relative(&names[last].bytes)),
                },
                0 | 0o100000 => EntryKind::File,
                0o040000 => EntryKind::Directory,
                0o120000 => EntryKind::Symlink {
                    target: targets
                        .get(file)
                        .map(|target| decode(target, &target.bytes))
                        .unwrap_or_default(),
                },
                _ => EntryKind::Special,
            };
            let index = self.entries.len();
            if kind.is_file() {
                self.files[file].entry = Some(index);
            }
            self.entries.push(Entry {
                index,
                path: decode(name, raw),
                raw_path: (!name.is_unicode).then(|| raw.to_vec()),
                size: kind.is_file().then(|| size(file)),
                meta: Metadata {
                    kind,
                    modified: times
                        .get(file)
                        .and_then(|time| time::from_unix(*time as i64)),
                    unix_mode: Some(mode(file) & 0o7777),
                    user: users.get(file).filter(|name| !name.is_empty()).cloned(),
                    group: groups.get(file).filter(|name| !name.is_empty()).cloned(),
                    ..Metadata::default()
                },
                ..Entry::default()
            });
        }
        // Whichever name comes with the content.
        for file in 0..count {
            self.files[file].entry = self.files[last_name(file)].entry;
        }
        Ok((0..count)
            .map(|file| match mode(file) & 0o170000 {
                _ if is_ghost(file) || last_name(file) != file => 0,
                0 | 0o100000 | 0o120000 => size(file),
                _ => 0,
            })
            .collect())
    }

    /// Hand out content from the payload. `wanted` are the entries that are waiting for it.
    fn read_payload(
        &self,
        wanted: &mut BTreeSet<usize>,
        is_all: bool,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<Flow> {
        let (input, stored) = match &self.payload {
            Payload::Archive { input, stored } => (input, stored),
            Payload::Unsupported(reason) => {
                while let Some(index) = wanted.pop_first() {
                    let error = Error::unsupported_method(*reason);
                    if deliver(sink, &self.entries[index], Err(error))? == Flow::Stop {
                        return Ok(Flow::Stop);
                    }
                }
                return Ok(Flow::Continue);
            }
        };
        let mut by_path = HashMap::new();
        let walker = Walker::new(input, self.lenient, 0);
        let mut scanner = cpio::Scanner::in_package(walker, Arc::clone(stored));
        let mut has_unknown = false;
        while is_all || !wanted.is_empty() {
            let Some(member) = scanner.next(ctx)? else {
                let is_more = input.drain(scanner.walker().at, ctx)?;
                if is_more || has_unknown {
                    ctx.warn(
                        "trailing_data",
                        "the package contains something that it does not mention",
                        None,
                    );
                }
                break;
            };
            input.report(member.data, ctx);
            // Links have no content of their own, folders have none at all.
            if member.stored == 0 {
                continue;
            }
            let file = member.file().or_else(|| {
                if by_path.is_empty() {
                    let files = self.files.iter().enumerate();
                    by_path.extend(files.map(|(file, details)| (&details.path[..], file)));
                }
                by_path.get(relative(&member.name.bytes)).copied()
            });
            let Some(file) = file.and_then(|file| self.files.get(file)) else {
                has_unknown = true;
                continue;
            };
            let Some(index) = file.entry.filter(|index| wanted.remove(index)) else {
                continue;
            };
            let entry = &self.entries[index];
            let content = input.source().cursor_at(member.data, member.stored);
            let content = Verified {
                inner: VerifyingReader::new(content, entry.size, None),
                hasher: file.digest.as_ref().map(|digest| digest.algorithm.hasher()),
                digest: file.digest.as_ref(),
            };
            if deliver(sink, entry, Ok(input.reporting(content, ctx)))? == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        while let Some(index) = wanted.pop_first() {
            let error = Error::corrupt("the file is missing in the package");
            if deliver(sink, &self.entries[index], Err(error))? == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }
}

fn open_payload(
    source: SharedSource,
    stored: Vec<u64>,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<Payload> {
    let head = source.read_up_to_at(0, 64 << 10)?;
    let is_plain = head.starts_with(b"0707");
    let codec = Codec::detect(&head).filter(|_| !is_plain);
    if codec.is_none() && !is_plain {
        return Ok(Payload::Unsupported(
            "the files are packed in an unknown way",
        ));
    }
    Ok(Payload::Archive {
        input: Input::new(source, codec, options, ctx),
        stored: Arc::new(stored),
    })
}

/// Compares the checksum of a file at its end.
struct Verified<'a, R> {
    inner: R,
    hasher: Option<Box<dyn DynDigest>>,
    digest: Option<&'a Digest>,
}

impl<R: Read> Read for Verified<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            if let Some(hasher) = &mut self.hasher {
                hasher.update(&buf[..n]);
            }
        } else if !buf.is_empty()
            && let (Some(hasher), Some(digest)) = (self.hasher.take(), self.digest)
            && !is_equal(&hasher.finalize(), &digest.hex)
        {
            return Err(Error::checksum("the checksum of the file is wrong").into());
        }
        Ok(n)
    }
}

/// What the header says about the package.
fn facts(header: &Header, is_source: bool) -> Option<String> {
    let text = |tag| {
        let text = header.text(tag).map(String::from_utf8_lossy);
        text.map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let version = text(tag::VERSION).map(|version| {
        let epoch = header.number(tag::EPOCH);
        let epoch = epoch.map(|epoch| format!("{epoch}:")).unwrap_or_default();
        let release = text(tag::RELEASE).map(|release| format!("-{release}"));
        format!("{epoch}{version}{}", release.unwrap_or_default())
    });
    let architecture = match is_source {
        true => Some("source".to_owned()),
        false => text(tag::ARCHITECTURE),
    };
    let description = [text(tag::SUMMARY), text(tag::DESCRIPTION)];
    let description: Vec<String> = description.into_iter().flatten().collect();
    let facts = [
        ("Package", text(tag::NAME)),
        ("Version", version),
        ("Architecture", architecture),
        ("License", text(tag::LICENSE)),
        ("Homepage", text(tag::URL)),
        (
            "Description",
            Some(description.join("\n")).filter(|text| !text.is_empty()),
        ),
    ];
    let facts = facts.into_iter();
    let facts = facts.filter_map(|(key, value)| Some(format!("{key}: {}", value?)));
    let facts = facts.collect::<Vec<_>>().join("\n");
    (!facts.is_empty()).then_some(facts)
}

impl ArchiveReader for RpmReader {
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
        let mut wanted = BTreeSet::new();
        let mut links = Vec::new();
        for entry in &self.entries {
            if !selection.contains(entry.index) {
                continue;
            }
            if entry.size.is_some_and(|size| size > 0) {
                wanted.insert(entry.index);
            } else if entry.meta.kind.data_source().is_some() {
                links.push(entry);
            } else if deliver(sink, entry, Ok(Box::new(io::empty())))? == Flow::Stop {
                return Ok(());
            }
        }
        let is_all = *selection == Selection::All;
        if self.read_payload(&mut wanted, is_all, ctx, sink)? == Flow::Stop {
            return Ok(());
        }
        for entry in links {
            if deliver(sink, entry, Ok(Box::new(io::empty())))? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    /// All files are in one stream.
    fn block(&self, _index: usize) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    #[test]
    fn checksums_are_compared_with_their_digits() {
        assert!(is_equal(&[0x01, 0xaf], b"01af"));
        assert!(is_equal(&[0x01, 0xaf], b"01AF"));
        for hex in [&b""[..], b"01", b"01a", b"01ae", b"01af0", b"01ag"] {
            assert!(!is_equal(&[0x01, 0xaf], hex));
        }
    }

    #[test]
    fn paths_become_relative() {
        for (path, expected) in [
            ("/usr/bin/x", "usr/bin/x"),
            ("./a", "a"),
            ("//b/", "b"),
            ("/", ""),
        ] {
            assert_eq!(relative(path.as_bytes()), expected.as_bytes());
        }
    }

    /// Values for a header, with their tags.
    #[derive(Default)]
    struct Builder {
        items: Vec<[u32; 4]>,
        data: Vec<u8>,
    }

    impl Builder {
        fn add(mut self, tag: u32, kind: u32, count: usize, data: &[u8]) -> Self {
            let offset = self.data.len() as u32;
            self.items.push([tag, kind, offset, count as u32]);
            self.data.extend(data);
            self
        }

        fn texts(self, tag: u32, texts: &[&str]) -> Self {
            let data: String = texts.iter().map(|text| format!("{text}\0")).collect();
            self.add(tag, 8, texts.len(), data.as_bytes())
        }

        fn numbers(self, tag: u32, numbers: &[u32]) -> Self {
            let data: Vec<u8> = numbers.iter().flat_map(|n| n.to_be_bytes()).collect();
            self.add(tag, 4, numbers.len(), &data)
        }

        fn header(&self) -> Vec<u8> {
            let mut header = b"\x8e\xad\xe8\x01\0\0\0\0".to_vec();
            header.extend((self.items.len() as u32).to_be_bytes());
            header.extend((self.data.len() as u32).to_be_bytes());
            header.extend(self.items.iter().flatten().flat_map(|n| n.to_be_bytes()));
            header.extend(&self.data);
            header
        }

        fn open(&self, payload: &[u8]) -> Result<RpmReader> {
            let mut lead = MAGIC.to_vec();
            lead.push(3);
            lead.resize(LEAD_LEN as usize, 0);
            let package = [
                lead,
                Builder::default().header(),
                self.header(),
                payload.to_vec(),
            ]
            .concat();
            RpmReader::new(Arc::new(package), &OpenOptions::default(), &Ctx::default())
        }
    }

    /// An archive with one file.
    fn payload(name: &str, content: &str) -> Vec<u8> {
        let mut archive = String::new();
        for (name, content) in [(name, content), ("TRAILER!!!", "")] {
            let octal = format!("{:042o}{:011o}", 1, 0);
            let sizes = format!("{:06o}{:011o}", name.len() + 1, content.len());
            archive += &format!("070707{octal}{sizes}{name}\0{content}");
        }
        archive.into_bytes()
    }

    /// What comes out for each entry.
    fn read(reader: &mut RpmReader) -> Vec<(String, Result<Vec<u8>>)> {
        let mut found = Vec::new();
        let mut sink = |entry: &Entry, data: &mut dyn Read| {
            let mut content = Vec::new();
            let result = data.read_to_end(&mut content);
            found.push((
                entry.path.clone(),
                result.map(|_| content).map_err(Error::from),
            ));
            Ok(Flow::Continue)
        };
        reader
            .read_entries(&Selection::All, &Ctx::default(), &mut sink)
            .unwrap();
        found
    }

    #[test]
    fn old_packages_have_whole_paths() {
        let builder = Builder::default()
            .texts(tag::OLD_PATHS, &["/etc/a", "/etc/lost"])
            .numbers(tag::SIZES, &[4, 1]);
        let mut reader = builder.open(&payload("./etc/a", "text")).unwrap();
        assert_eq!(reader.info.variant.as_deref(), Some("3"));
        assert_eq!(reader.info.comment, None);
        let found = read(&mut reader);
        assert_eq!(found[0].0, "etc/a");
        assert_eq!(found[0].1.as_ref().unwrap(), b"text");
        // Files that the payload does not have are reported.
        assert_eq!(found[1].0, "etc/lost");
        let error = found[1].1.as_ref().unwrap_err();
        assert_eq!(error.code(), ErrorCode::Corrupt);
    }

    #[test]
    fn differing_sizes_are_errors() {
        let builder = Builder::default()
            .texts(tag::OLD_PATHS, &["a"])
            .numbers(tag::SIZES, &[3]);
        let mut reader = builder.open(&payload("a", "text")).unwrap();
        assert!(read(&mut reader)[0].1.is_err());
    }

    #[test]
    fn unknown_payloads_can_be_listed() {
        let names = Builder::default()
            .texts(tag::OLD_PATHS, &["a", "empty"])
            .numbers(tag::SIZES, &[4, 0]);
        let delta = Builder {
            items: names.items.clone(),
            data: names.data.clone(),
        };
        let delta = delta.texts(tag::PAYLOAD_FORMAT, &["drpm"]);
        for (package, payload) in [(names, &b"unknown"[..]), (delta, &payload("a", "text"))] {
            let mut reader = package.open(payload).unwrap();
            let found = read(&mut reader);
            assert_eq!(found.len(), 2);
            let (failed, intact): (Vec<_>, Vec<_>) =
                found.into_iter().partition(|(name, _)| name == "a");
            let error = failed[0].1.as_ref().unwrap_err();
            assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
            assert!(intact[0].1.is_ok());
        }
    }

    #[test]
    fn paths_cannot_use_up_the_memory() {
        let count = 70;
        let folder = "x".repeat(1 << 20);
        let builder = Builder::default()
            .texts(tag::NAMES, &vec!["name"; count])
            .numbers(tag::FOLDER_INDICES, &vec![0; count])
            .texts(tag::FOLDERS, &[&folder]);
        let error = builder.open(b"").err().unwrap();
        assert_eq!(error.code(), ErrorCode::LimitExceeded);
        let builder = Builder::default()
            .texts(tag::NAMES, &["name"])
            .numbers(tag::FOLDER_INDICES, &[1])
            .texts(tag::FOLDERS, &["/"]);
        let error = builder.open(b"").err().unwrap();
        assert_eq!(error.code(), ErrorCode::Corrupt);
    }
}
