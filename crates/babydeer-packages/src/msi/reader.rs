//! Reading installer packages and other compound files.

use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    path::PathBuf,
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, ErrorCode, Metadata, Result,
    charset::{CodePage, NameDecoder, NameEncoding},
    format::{FormatInfo, Input, OpenOptions},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{FileSource, SourceExt},
    time::{from_dos, from_filetime},
};

use super::{
    decode_name, is_package,
    tables::{Schema, Strings, Table},
};
use crate::{
    cab::{Found, Neighbours, Set},
    compound::{Compound, Kind, all},
};

/// Where everything is that is not a file of the program.
const STREAMS: &str = "[Streams]";

/// The only cabinet of a merge module.
const MODULE_CABINET: &str = "MergeModule.CABinet";

const MAX_DEPTH: usize = 256;
const MAX_PATH_LEN: usize = 64 << 10;
/// Their numbers are positive and have 16 bits.
const MAX_MEDIA: usize = 0x7fff;

/// Where the data of an entry is.
#[derive(Debug, Clone)]
enum Content {
    Nothing,
    Stream(usize),
    /// Number of the set of cabinets and of the file in it.
    Packed(usize, usize),
    Unreadable(Error),
}

struct Archive {
    compound: Compound,
    cabinets: Vec<Set>,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    contents: Vec<Content>,
}

struct MsiReader(Arc<Archive>);

pub(super) fn open(
    format: &'static FormatInfo,
    input: &Input,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<Box<dyn ArchiveReader>> {
    let compound = Compound::read(&input.source, options.lenient, ctx)?;
    let mut archive = Archive {
        info: ArchiveInfo {
            format: format.id.to_owned(),
            damaged: compound.damaged,
            ..ArchiveInfo::default()
        },
        compound,
        cabinets: Vec::new(),
        entries: Vec::new(),
        contents: Vec::new(),
    };
    let mut unpacked = HashSet::new();
    if is_package(archive.compound.class) {
        match archive.add_files(input, options, ctx) {
            // Without its tables, a package is still a compound file.
            Err(e) if options.lenient && !e.is_fatal() => archive.info.damaged = true,
            result => unpacked = result?,
        }
    }
    archive.add_streams(&unpacked, ctx)?;
    Ok(Box::new(MsiReader(Arc::new(archive))))
}

/// The streams of a package by their real names. `true` stands for tables.
type Streams = HashMap<(bool, String), usize>;

impl Archive {
    fn push(&mut self, mut entry: Entry, content: Content) {
        entry.index = self.entries.len();
        self.entries.push(entry);
        self.contents.push(content);
    }

    /// The files that the package installs. Returns the streams with their cabinets.
    fn add_files(
        &mut self,
        input: &Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<HashSet<usize>> {
        let mut streams = Streams::new();
        for (index, item) in self.compound.items.iter().enumerate() {
            if item.kind == Kind::Stream && item.parent.is_none() {
                let name = decode_name(&item.name);
                let (name, is_table) = name.unwrap_or_else(|| (readable(&item.name), false));
                streams.insert((is_table, name), index);
            }
        }
        let compound = &self.compound;
        let read = |name: &str| match streams.get(&(true, name.to_owned())) {
            Some(&index) => all(compound.stream(index)?, ctx),
            None => Ok(Vec::new()),
        };
        let pool = read("_StringPool")?;
        if pool.is_empty() {
            return Ok(HashSet::new());
        }
        let strings = Strings::new(&pool, read("_StringData")?)?;
        let schema = Schema::new(read("_Columns")?, &strings);
        let table = |name: &str| Ok::<_, Error>(schema.table(name, read(name)?, &strings));

        let files = table("File")?;
        ctx.limits().check_entries(files.rows as u64)?;
        let folders = Folders::new(&table("Directory")?, &table("Component")?);
        let decoder = decoder(&strings, &files, &folders, options);
        if let NameEncoding::Fixed(_) = options.encoding {
            self.info.name_encoding = Some(decoder.code_page().label());
        }
        self.info.comment = product(&table("Property")?, decoder);

        let mut media: Vec<(i32, String)> = Vec::new();
        let list = table("Media")?;
        for row in 0..list.rows.min(MAX_MEDIA) {
            let last = list.number(row, "LastSequence").unwrap_or(0);
            media.push((last, decoder.decode(list.text(row, "Cabinet"))));
        }
        media.sort_by_key(|(last, _)| *last);
        if streams.contains_key(&(false, MODULE_CABINET.to_owned())) {
            media.push((i32::MAX, format!("#{MODULE_CABINET}")));
        }

        let mut cabinets = Cabinets {
            compound,
            streams: &streams,
            neighbours: input.path.as_deref().map(Neighbours::new),
            decoder,
            sets: Vec::new(),
            places: HashMap::new(),
            files: 0,
            opened: HashMap::new(),
            unpacked: HashSet::new(),
        };
        for (_, name) in &media {
            cabinets.open(name, options.lenient, ctx)?;
        }

        let mut rows: Vec<usize> = (0..files.rows).collect();
        rows.sort_by_key(|&row| files.number(row, "Sequence"));
        let mut new = Vec::with_capacity(rows.len());
        let mut path_bytes = 0;
        for row in rows {
            let sequence = files.number(row, "Sequence").unwrap_or(0);
            let at = media.partition_point(|(last, _)| *last < sequence);
            let medium = media.get(at).map(|(_, name)| &name[..]);
            let content = cabinets.take(medium, files.text(row, "File"));
            let entry = file(&files, row, &folders, decoder, &content, &cabinets);
            // A long name is stored once, but can belong to many files.
            path_bytes += entry.path.len() as u64;
            ctx.limits().check_decoder_memory(path_bytes)?;
            new.push((entry, content));
        }
        self.info.solid = cabinets.sets.iter().any(|set| !set.set.files.is_empty());
        self.info.damaged |= cabinets.sets.iter().any(|set| set.set.damaged);
        let unpacked = cabinets.unpacked;
        self.cabinets = cabinets.sets.into_iter().map(|opened| opened.set).collect();
        for (entry, content) in new {
            self.push(entry, content);
        }
        Ok(unpacked)
    }

    /// Everything as it is stored, in a folder of its own if there are files. What has been
    /// `unpacked` is not needed any more.
    fn add_streams(&mut self, unpacked: &HashSet<usize>, ctx: &Ctx) -> Result<()> {
        let is_package = is_package(self.compound.class);
        let base = match self.entries.is_empty() {
            true => String::new(),
            false => {
                let entry = Entry {
                    path: STREAMS.to_owned(),
                    meta: Metadata {
                        kind: EntryKind::Directory,
                        ..Metadata::default()
                    },
                    ..Entry::default()
                };
                self.push(entry, Content::Nothing);
                format!("{STREAMS}/")
            }
        };
        let mut paths: Vec<String> = Vec::with_capacity(self.compound.items.len());
        let mut path_bytes = 0;
        for index in 0..self.compound.items.len() {
            let item = &self.compound.items[index];
            let decoded = is_package.then(|| decode_name(&item.name)).flatten();
            let name = match decoded {
                Some((name, true)) => format!("{name}.table"),
                Some((name, false)) => name,
                None => readable(&item.name),
            };
            // A slash would look like a folder.
            let name = name.replace('/', "_");
            let path = match item.parent.and_then(|parent| paths.get(parent)) {
                Some(folder) => format!("{folder}/{name}"),
                None => format!("{base}{name}"),
            };
            path_bytes += path.len() as u64;
            ctx.limits().check_decoder_memory(path_bytes)?;
            let is_stream = item.kind == Kind::Stream;
            let entry = Entry {
                path: path.clone(),
                meta: Metadata {
                    kind: match is_stream {
                        true => EntryKind::File,
                        false => EntryKind::Directory,
                    },
                    created: from_filetime(item.created),
                    modified: from_filetime(item.modified),
                    ..Metadata::default()
                },
                size: is_stream.then_some(item.size),
                packed_size: is_stream.then_some(item.size),
                method: is_stream.then(|| "Store".to_owned()),
                ..Entry::default()
            };
            paths.push(path);
            if unpacked.contains(&index) && !self.cabinets.is_empty() {
                continue;
            }
            let content = match is_stream {
                true => Content::Stream(index),
                false => Content::Nothing,
            };
            self.push(entry, content);
            ctx.limits().check_entries(self.entries.len() as u64)?;
        }
        Ok(())
    }

    fn stream(&self, index: usize) -> Result<Box<dyn Read>> {
        let source = self.compound.stream(index)?;
        let size = source.size();
        Ok(Box::new(VerifyingReader::new(
            source.cursor(),
            Some(size),
            None,
        )))
    }
}

/// A set of cabinets, and which of its files belong to a file of the package.
struct Opened {
    set: Set,
    files: HashMap<Vec<u8>, usize>,
}

/// Where a cabinet is, whatever it is called.
#[derive(PartialEq, Eq, Hash)]
enum Place {
    Stream(usize),
    File(PathBuf),
}

struct Cabinets<'a> {
    compound: &'a Compound,
    streams: &'a Streams,
    neighbours: Option<Neighbours>,
    decoder: NameDecoder,
    sets: Vec<Opened>,
    /// The set of every cabinet that has been opened. Media can have the same one, or several
    /// of a set.
    places: HashMap<Place, usize>,
    /// How many files there are in all sets.
    files: usize,
    /// What came out of opening the cabinet with a name.
    opened: HashMap<String, Result<usize>>,
    /// The streams with cabinets.
    unpacked: HashSet<usize>,
}

impl Cabinets<'_> {
    fn find(&mut self, name: &str) -> Option<Place> {
        let Some(name) = name.strip_prefix('#') else {
            let found = self.neighbours.as_mut().and_then(|n| n.find(name));
            return found.map(Place::File);
        };
        let exact = self.streams.get(&(false, name.to_owned()));
        let found = exact.or_else(|| {
            let mut streams = self.streams.iter();
            let same = |(_, other): &(bool, String)| other.eq_ignore_ascii_case(name);
            streams.find(|(key, _)| same(key)).map(|(_, index)| index)
        });
        found.copied().map(Place::Stream)
    }

    fn source(&mut self, place: &Place) -> Result<Found> {
        Ok(match place {
            Place::Stream(index) => {
                let source = self.compound.stream(*index)?;
                self.unpacked.insert(*index);
                Found::Stream(source)
            }
            Place::File(path) => Found::File(path.clone()),
        })
    }

    /// Open a cabinet as it is called in the table `Media`.
    fn open(&mut self, name: &str, lenient: bool, ctx: &Ctx) -> Result<()> {
        if name.is_empty() || self.opened.contains_key(name) {
            return Ok(());
        }
        let unpacked = self.unpacked.clone();
        let result = self.open_set(name, lenient, ctx);
        if result.is_err() {
            self.unpacked = unpacked;
        }
        let result = match result {
            Err(e) if e.is_fatal() || e.code() == ErrorCode::LimitExceeded => return Err(e),
            result => result,
        };
        if let Err(e) = &result
            && e.code() == ErrorCode::MissingVolume
        {
            ctx.warn("missing_volume", e.message(), None);
        }
        self.opened.insert(name.to_owned(), result);
        Ok(())
    }

    fn open_set(&mut self, name: &str, lenient: bool, ctx: &Ctx) -> Result<usize> {
        let missing = || {
            let error = Error::new(
                ErrorCode::MissingVolume,
                format!("the cabinet {name} is missing"),
            );
            error.with_path(name)
        };
        let place = self.find(name).ok_or_else(missing)?;
        if let Some(number) = self.places.get(&place) {
            return Ok(*number);
        }
        let source = match self.source(&place)? {
            Found::File(path) => FileSource::shared(path)?,
            Found::Stream(source) => source,
        };
        let is_inside = name.starts_with('#');
        let decoder = self.decoder;
        let set = Set::open(source, lenient, self.files, ctx, &mut |other| {
            let other = decoder.decode(other);
            let place = self.find(&if is_inside {
                format!("#{other}")
            } else {
                other
            });
            place.map(|place| self.source(&place)).transpose()
        })?;
        let number = self.sets.len();
        self.files += set.files.len();
        self.places.insert(place, number);
        for path in set.paths.iter().flatten() {
            self.places.insert(Place::File(path.clone()), number);
        }
        let keys = set.files.iter().enumerate();
        let files = keys
            .map(|(index, file)| (file.name.clone(), index))
            .collect();
        self.sets.push(Opened { set, files });
        Ok(number)
    }

    /// Find the data of a file, which should be in the cabinet `medium`.
    fn take(&mut self, medium: Option<&str>, key: &[u8]) -> Content {
        let expected = medium.and_then(|name| self.opened.get(name));
        let first = expected.and_then(|result| result.as_ref().ok().copied());
        // Every file is taken only once, even if two of them claim to be the same.
        for number in first.into_iter().chain(0..self.sets.len()) {
            if let Some(file) = self.sets[number].files.remove(key) {
                return Content::Packed(number, file);
            }
        }
        Content::Unreadable(match (medium, expected) {
            (_, Some(Err(e))) => e.clone(),
            (None | Some(""), _) => {
                let message = "the file is not in the package, but was next to it";
                Error::new(ErrorCode::MissingVolume, message)
            }
            _ => Error::corrupt("the file is not in the cabinet where it should be"),
        })
    }
}

fn file(
    files: &Table<'_>,
    row: usize,
    folders: &Folders<'_>,
    decoder: NameDecoder,
    content: &Content,
    cabinets: &Cabinets<'_>,
) -> Entry {
    // Read-only, hidden and system mean the same as in Windows.
    const ATTRIBUTES: i32 = 7;
    let mut path = folders.path(files.text(row, "Component_"), decoder);
    path.push_str(&decoder.decode(long_name(files.text(row, "FileName"))));
    let mut entry = Entry {
        path,
        meta: Metadata {
            kind: EntryKind::File,
            ..Metadata::default()
        },
        size: files
            .number(row, "FileSize")
            .and_then(|n| n.try_into().ok()),
        ..Entry::default()
    };
    if let Some(attributes) = files.number(row, "Attributes") {
        entry.meta.dos_attributes = Some((attributes & ATTRIBUTES) as u32);
    }
    if let Content::Packed(number, index) = content {
        let set = &cabinets.sets[*number].set;
        let file = &set.files[*index];
        entry.size = Some(file.size);
        entry.packed_size = set.is_stored(file).then_some(file.size);
        entry.method = Some(set.method(file));
        entry.meta.modified = from_dos(file.date, file.time);
    }
    entry
}

/// The directories that files are installed to.
struct Folders<'a> {
    /// Parent and name of each directory.
    folders: HashMap<&'a [u8], (&'a [u8], &'a [u8])>,
    components: HashMap<&'a [u8], &'a [u8]>,
}

impl<'a> Folders<'a> {
    fn new(folders: &Table<'a>, components: &Table<'a>) -> Self {
        let folder = |row| {
            let parent = folders.text(row, "Directory_Parent");
            let name = folder_name(folders.text(row, "DefaultDir"));
            (folders.text(row, "Directory"), (parent, name))
        };
        let component = |row| {
            let folder = components.text(row, "Directory_");
            (components.text(row, "Component"), folder)
        };
        Folders {
            folders: (0..folders.rows).map(folder).collect(),
            components: (0..components.rows).map(component).collect(),
        }
    }

    /// The path of a component, with a slash at its end.
    fn path(&self, component: &[u8], decoder: NameDecoder) -> String {
        let mut names = Vec::new();
        let mut key = self.components.get(component).copied().unwrap_or_default();
        let mut len = 0;
        while let Some(&(parent, name)) = self.folders.get(key) {
            // The root is the folder that the package comes from.
            if parent.is_empty() || parent == key || names.len() > MAX_DEPTH {
                break;
            }
            // Many folders can have the same long name.
            len += name.len();
            if len > MAX_PATH_LEN {
                break;
            }
            names.push(name);
            key = parent;
        }
        let mut path = String::new();
        for name in names.into_iter().rev().filter(|name| !name.is_empty()) {
            path.push_str(&decoder.decode(name));
            path.push('/');
        }
        path
    }
}

/// The names of streams with a certain meaning begin with a control character.
fn readable(name: &[u16]) -> String {
    let mut readable = String::new();
    for c in String::from_utf16_lossy(name).chars() {
        match c.is_control() {
            true => readable.extend(format!("[{}]", u32::from(c)).chars()),
            false => readable.push(c),
        }
    }
    readable
}

/// `SHORT~1.TXT|Long name.txt`
fn long_name(name: &[u8]) -> &[u8] {
    name.rsplit(|&byte| byte == b'|').next().unwrap_or(name)
}

/// The name of a folder where it is installed or else, if that depends on the computer, in the
/// package. Empty if it is the same as its parent.
fn folder_name(name: &[u8]) -> &[u8] {
    let names = name.split(|&byte| byte == b':').map(long_name);
    names
        .into_iter()
        .find(|name| *name != b".")
        .unwrap_or_default()
}

/// Packages tell their code page, if they need any.
fn decoder(
    strings: &Strings,
    files: &Table<'_>,
    folders: &Folders<'_>,
    options: &OpenOptions,
) -> NameDecoder {
    let encoding = match (options.encoding, strings.code_page) {
        (NameEncoding::Auto, number) if number != 0 => match CodePage::for_number(number) {
            Some(page) => NameEncoding::Fixed(page),
            None => NameEncoding::Auto,
        },
        (encoding, _) => encoding,
    };
    let names = (0..files.rows).map(|row| files.text(row, "FileName"));
    let names = names.chain(folders.folders.values().map(|(_, name)| *name));
    NameDecoder::new(names, encoding, options.locale.as_deref())
}

/// What is installed: name, version and manufacturer.
fn product(properties: &Table<'_>, decoder: NameDecoder) -> Option<String> {
    let find = |name: &str| {
        let row = (0..properties.rows)
            .find(|&row| properties.text(row, "Property") == name.as_bytes())?;
        let value = decoder.decode(properties.text(row, "Value"));
        (!value.is_empty()).then_some(value)
    };
    let name = find("ProductName")?;
    let version = find("ProductVersion").map(|version| format!(" {version}"));
    let maker = find("Manufacturer").map(|maker| format!("\n{maker}"));
    Some([Some(name), version, maker].into_iter().flatten().collect())
}

impl ArchiveReader for MsiReader {
    fn info(&self) -> &ArchiveInfo {
        &self.0.info
    }

    fn entries(&self) -> &[Entry] {
        &self.0.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let archive = &*self.0;
        // For each set of cabinets, the files in it and the entries they belong to.
        let mut packed: Vec<HashMap<usize, usize>> = vec![HashMap::new(); archive.cabinets.len()];
        for (index, entry) in archive.entries.iter().enumerate() {
            if !selection.contains(index) {
                continue;
            }
            ctx.check_cancelled()?;
            let data = match &archive.contents[index] {
                Content::Packed(set, file) => {
                    packed[*set].insert(*file, index);
                    continue;
                }
                Content::Nothing => Ok(Box::new(io::empty()) as Box<dyn Read>),
                Content::Stream(stream) => archive.stream(*stream),
                Content::Unreadable(error) => Err(error.clone()),
            };
            if deliver(sink, entry, data)? == Flow::Stop {
                return Ok(());
            }
        }
        for (set, files) in archive.cabinets.iter().zip(packed) {
            let mut is_done = false;
            let wanted = files.keys().copied().collect();
            let mut deliver = |file: usize, data: Result<Box<dyn Read + '_>>| {
                let flow = deliver(sink, &archive.entries[files[&file]], data)?;
                is_done |= flow == Flow::Stop;
                Ok(flow)
            };
            set.read_files(wanted, ctx, &mut deliver)?;
            if is_done {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(MsiReader(Arc::clone(&self.0))))
    }

    fn block(&self, index: usize) -> usize {
        let archive = &self.0;
        let Some(&Content::Packed(set, file)) = archive.contents.get(index) else {
            return index;
        };
        let before = archive.cabinets[..set].iter().map(Set::folder_count);
        let folder = archive.cabinets[set].files[file].folder;
        archive.entries.len() + before.sum::<usize>() + folder
    }
}
