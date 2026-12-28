//! Writing ISO 9660 images with Joliet and Rock Ridge.
//!
//! The same files get two trees of folders. The primary one has short names in capital
//! letters for everybody, and what Unix knows about the files in its Rock Ridge fields.
//! The Joliet one has names in UTF-16 for Windows, up to 103 characters long. That is
//! more than the 64 of the specification, but it is what other programs write and all
//! systems read. Links exist only in the primary tree.
//!
//! The standard does not say where anything has to be, except for the volume
//! descriptors. So the data comes first, as soon as it arrives, and what depends on the
//! complete list follows at the end:
//!
//! | Blocks | |
//! |---|---|
//! | 0 to 15 | zeros |
//! | 16 to 18 | primary descriptor, Joliet descriptor, end of the list; written last |
//! | 19 | the files, each beginning with a new block |
//! | | path tables of both trees, each in both byte orders |
//! | | folders of the primary tree |
//! | | Rock Ridge fields that do not fit into their records |
//! | | folders of the Joliet tree |
//! | | files with names that are too long for a record |
//! | | 150 blocks of zeros, because drives read ahead when a disc has been burnt |
//!
//! libarchive, which is behind many other programs, depends on this order. It ignores
//! the Rock Ridge fields if the Joliet tree comes first. Fields outside of the records
//! are read only if they follow the last folder immediately and precede the data of
//! their file. This is why files of the last kind have to wait in a temporary file. Few
//! names have more than 165 bytes.

use std::{
    collections::{HashMap, HashSet},
    io::{self, Read, Seek, SeekFrom, Write},
};

use babydeer_core::{
    Ctx, EntryKind, Error, Metadata, Result,
    output::Output,
    source::{SharedSource, SourceExt},
    time::Timestamp,
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader,
        WriteSummary, spool,
    },
};
use jiff::tz::TimeZone;

use super::{FIRST_DESCRIPTOR, FOLDER, HIDDEN, SECTOR};

const BLOCK: usize = SECTOR as usize;
const DESCRIPTORS: usize = 3;
const PADDING: u64 = 150;
const COPY_BUFFER: usize = 256 << 10;

/// The largest piece of a file. The length has 32 bits, and all pieces but the last
/// consist of whole blocks.
#[cfg(not(test))]
const LARGEST_EXTENT: u64 = 0xffff_f800;
/// Nobody wants to write 4 GiB for a test.
#[cfg(test)]
const LARGEST_EXTENT: u64 = 0x8000;
const CONTINUED: u8 = 0x80;

/// The path table has 16 bits for the number of a folder.
const MOST_FOLDERS: usize = 65535;

/// The records of a folder have at most this many bytes, which is an even number.
const LONGEST_RECORD: usize = 254;
const RECORD_HEAD: usize = 33;

const LONGEST_LABEL: usize = 32;
/// Characters without the dot, from level 2 of the standard on.
const LONGEST_NAME: usize = 30;
/// Characters of the shortest names, those of DOS.
const SHORT_NAME: usize = 11;
const LONGEST_JOLIET_NAME: usize = 103;
/// Bytes of a name that always fit into a record, together with a short name of eight
/// and three characters and the attributes.
const LONGEST_NAME_IN_RECORD: usize = 165;

/// The names of a folder for itself and for the one above.
const ITSELF: &[u8] = &[0];
const ABOVE: &[u8] = &[1];

/// The content of a file, a link or a folder.
#[derive(Clone, Debug)]
enum Kind {
    Folder,
    File {
        block: u32,
        size: u64,
    },
    /// A file that is written at the end.
    Waiting {
        number: usize,
        size: u64,
    },
    Link {
        target: String,
    },
}

#[derive(Debug)]
struct Item {
    parent: usize,
    name: String,
    kind: Kind,
    mode: Option<u32>,
    uid: u32,
    gid: u32,
    is_hidden: bool,
    modified: Option<[u8; 7]>,
    created: Option<[u8; 7]>,
    /// The first name of the same file.
    same_as: Option<usize>,
    links: u32,
}

impl Item {
    fn new(parent: usize, name: &str, kind: Kind) -> Self {
        Item {
            parent,
            name: name.to_owned(),
            kind,
            mode: None,
            uid: 0,
            gid: 0,
            is_hidden: false,
            modified: None,
            created: None,
            same_as: None,
            links: 1,
        }
    }

    fn is_folder(&self) -> bool {
        matches!(self.kind, Kind::Folder)
    }

    /// Mode with the type of the file. Read-only files of Windows have no mode.
    fn full_mode(&self) -> u32 {
        let (kind, usual) = match self.kind {
            Kind::Folder => (0o040_000, 0o755),
            Kind::File { .. } | Kind::Waiting { .. } => (0o100_000, 0o644),
            Kind::Link { .. } => (0o120_000, 0o777),
        };
        kind | self.mode.unwrap_or(usual)
    }
}

#[derive(Debug)]
pub(crate) struct IsoWriter {
    output: Output,
    label: Option<String>,
    /// The first one is the root folder.
    items: Vec<Item>,
    /// By folder and name.
    known: HashMap<(usize, String), usize>,
    /// Number of folders, including the root folder.
    folders: usize,
    newest: Option<Timestamp>,
    waiting: Vec<SharedSource>,
    buffer: Vec<u8>,
    summary: WriteSummary,
}

impl IsoWriter {
    pub fn new(mut output: Output, options: &CreateOptions) -> Result<Self> {
        let label = options.extra.get("label").map(|label| label.trim());
        let label = label.filter(|label| !label.is_empty()).map(str::to_owned);
        if let Some(label) = &label
            && (label.chars().count() > LONGEST_LABEL || label.chars().any(char::is_control))
        {
            return Err(Error::invalid_argument(format!(
                "the label of a disc has at most {LONGEST_LABEL} characters"
            )));
        }
        let start = FIRST_DESCRIPTOR as usize + DESCRIPTORS;
        output.write_all(&vec![0; start * BLOCK])?;
        let mut root = Item::new(0, "", Kind::Folder);
        root.links = 2;
        Ok(IsoWriter {
            output,
            label,
            items: vec![root],
            known: HashMap::new(),
            folders: 1,
            newest: None,
            waiting: Vec::new(),
            buffer: vec![0; COPY_BUFFER],
            summary: WriteSummary::default(),
        })
    }

    /// The folder an entry goes into, and the name it has there. Folders that have not
    /// been added are made.
    fn place<'a>(&mut self, path: &'a str) -> Result<(usize, &'a str)> {
        let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut parent = 0;
        for folder in folders.split('/').filter(|folder| !folder.is_empty()) {
            parent = self.folder(parent, folder)?;
        }
        Ok((parent, name))
    }

    fn folder(&mut self, parent: usize, name: &str) -> Result<usize> {
        if let Some(index) = self.find(parent, name)
            && self.items[index].is_folder()
        {
            return Ok(index);
        }
        self.folders += 1;
        if self.folders > MOST_FOLDERS {
            return Err(Error::unsupported_operation(format!(
                "an ISO image cannot have more than {MOST_FOLDERS} folders"
            )));
        }
        Ok(self.push(Item::new(parent, name, Kind::Folder)))
    }

    fn find(&self, parent: usize, name: &str) -> Option<usize> {
        self.known.get(&(parent, name.to_owned())).copied()
    }

    fn find_path(&self, path: &str) -> Option<usize> {
        path.split('/')
            .try_fold(0, |parent, name| self.find(parent, name))
    }

    fn push(&mut self, item: Item) -> usize {
        let index = self.items.len();
        if item.is_folder() {
            self.items[item.parent].links += 1;
        }
        self.known.insert((item.parent, item.name.clone()), index);
        self.items.push(item);
        index
    }

    /// Everything but the content.
    fn describe(&mut self, index: usize, path: &str, meta: &Metadata, ctx: &Ctx) {
        const READ_ONLY: u32 = 1;
        const HIDDEN_FILE: u32 = 2;
        let attributes = meta.dos_attributes.unwrap_or(0);
        self.newest = self.newest.max(meta.modified);
        let mut is_changed = false;
        let mut time = |time: Option<Timestamp>| {
            let (time, is_exact) = short_time(time?);
            is_changed |= !is_exact;
            Some(time)
        };
        let item = &mut self.items[index];
        item.modified = time(meta.modified);
        item.created = time(meta.created);
        item.mode = meta.unix_mode.map(|mode| mode & 0o7777);
        if item.mode.is_none() && attributes & READ_ONLY != 0 && !item.is_folder() {
            item.mode = Some(0o444);
        }
        item.uid = meta.uid.unwrap_or(0);
        item.gid = meta.gid.unwrap_or(0);
        item.is_hidden = attributes & HIDDEN_FILE != 0;
        if is_changed {
            let message = "an ISO image can only store times between 1900 and 2155";
            ctx.warn("time_changed", message, Some(path));
        }
        let is_changed = item.name.encode_utf16().count() > LONGEST_JOLIET_NAME
            || item.name.contains(is_not_for_joliet);
        if !matches!(item.kind, Kind::Link { .. }) && is_changed {
            let message = "the name is too long or has characters that Windows does not find in \
                           an ISO image, there it will be a similar one";
            ctx.warn("name_changed", message, Some(path));
        }
    }

    /// Number of the block that comes next, after filling up the last one.
    fn next_block(&mut self) -> Result<u32> {
        let position = self.output.position();
        let missing = position.next_multiple_of(SECTOR) - position;
        self.output.write_all(&[0; BLOCK][..missing as usize])?;
        u32::try_from(self.output.position() / SECTOR)
            .map_err(|_| Error::unsupported_operation("an ISO image cannot be larger than 8 TiB"))
    }

    fn fail(&mut self, path: String, error: &Error, ctx: &Ctx) {
        ctx.finish_entry(&path, Err(error));
        self.summary.failures.push(InputFailure::new(path, error));
    }

    /// Keep the content for the end.
    fn keep(&mut self, data: &mut EntryData<'_>, ctx: &Ctx) -> Result<Result<Kind>> {
        let mut reader = ProgressReader::new(data.open()?, ctx);
        let source = match spool(&mut reader, ctx) {
            Ok(source) => source,
            Err(e) => return Ok(Err(reader.take_failure().ok_or(e)?)),
        };
        let size = source.size();
        self.waiting.push(source);
        let number = self.waiting.len() - 1;
        Ok(Ok(Kind::Waiting { number, size }))
    }

    /// A link may give a long name to a file whose data has been written. Copy the data
    /// to the end, because it must not precede the fields with the name. The first copy
    /// stays where it is, but nothing refers to it.
    fn move_behind_names(&mut self, ctx: &Ctx) -> Result<()> {
        let mut moved = HashMap::new();
        for item in &self.items {
            let Kind::File { block, size } = item.kind else {
                continue;
            };
            let is_long = item.name.len() > LONGEST_NAME_IN_RECORD;
            if !is_long || size == 0 || moved.contains_key(&block) {
                continue;
            }
            let mut written = Written {
                output: &mut self.output,
                at: u64::from(block) * SECTOR,
                left: size,
            };
            self.waiting.push(spool(&mut written, ctx)?);
            moved.insert(block, self.waiting.len() - 1);
        }
        for item in &mut self.items {
            if let Kind::File { block, size } = item.kind
                && size > 0
                && let Some(&number) = moved.get(&block)
            {
                item.kind = Kind::Waiting { number, size };
            }
        }
        Ok(())
    }

    /// Give the waiting files their places from the given block on. Returns the next
    /// free one.
    fn place_waiting(&mut self, mut next: u64) -> u64 {
        let mut blocks = Vec::with_capacity(self.waiting.len());
        for file in &self.waiting {
            // The caller refuses images that are too large.
            let block = u32::try_from(next).unwrap_or(u32::MAX);
            blocks.push(if file.size() == 0 { 0 } else { block });
            next += file.size().div_ceil(SECTOR);
        }
        for item in &mut self.items {
            if let Kind::Waiting { number, size } = item.kind {
                let block = blocks[number];
                item.kind = Kind::File { block, size };
            }
        }
        next
    }

    fn write_folders(&mut self, tree: &Tree, ctx: &Ctx) -> Result<()> {
        for &folder in &tree.folders {
            ctx.check_cancelled()?;
            self.output.write_all(&tree.folder(&self.items, folder))?;
        }
        Ok(())
    }

    fn write_waiting(&mut self, ctx: &Ctx) -> Result<()> {
        for file in std::mem::take(&mut self.waiting) {
            let mut data = file.cursor();
            loop {
                ctx.check_cancelled()?;
                let len = data.read(&mut self.buffer)?;
                if len == 0 {
                    break;
                }
                self.output.write_all(&self.buffer[..len])?;
            }
            self.next_block()?;
        }
        Ok(())
    }

    /// Copy the content. If it could not be read, nothing is left of it.
    fn store(&mut self, data: &mut EntryData<'_>, ctx: &Ctx) -> Result<Result<Kind>> {
        let block = self.next_block()?;
        let start = self.output.position();
        let mut reader = ProgressReader::new(data.open()?, ctx);
        loop {
            match reader.read(&mut self.buffer) {
                Ok(0) => break,
                Ok(len) => self.output.write_all(&self.buffer[..len])?,
                Err(e) => {
                    let failure = reader.take_failure().ok_or(e)?;
                    self.output.truncate(start)?;
                    return Ok(Err(failure));
                }
            }
        }
        let size = reader.count();
        // Nobody must look for the data of an empty file.
        let block = if size == 0 { 0 } else { block };
        Ok(Ok(Kind::File { block, size }))
    }
}

impl ArchiveWriter for IsoWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry {
            path,
            meta,
            mut data,
        } = entry;
        let (parent, name) = self.place(&path)?;
        let mut same_as = None;
        let kind = match &meta.kind {
            EntryKind::Directory => Kind::Folder,
            EntryKind::Symlink { target } => Kind::Link {
                target: target.clone(),
            },
            EntryKind::File => {
                let stored = match name.len() > LONGEST_NAME_IN_RECORD {
                    true => self.keep(&mut data, ctx)?,
                    false => self.store(&mut data, ctx)?,
                };
                match stored {
                    Ok(kind) => kind,
                    Err(failure) => {
                        self.fail(path, &failure, ctx);
                        return Ok(());
                    }
                }
            }
            EntryKind::Hardlink { target } | EntryKind::Copy { target } => {
                let Some(first) = self.find_path(target) else {
                    let error = "the file that a link refers to is not in the image";
                    let error = Error::new(babydeer_core::ErrorCode::NotFound, error);
                    self.fail(path, &error, ctx);
                    return Ok(());
                };
                let first = self.items[first].same_as.unwrap_or(first);
                if matches!(meta.kind, EntryKind::Hardlink { .. }) {
                    same_as = Some(first);
                }
                self.items[first].kind.clone()
            }
            EntryKind::Special => {
                let error = Error::unsupported_operation("an ISO image cannot store devices");
                self.fail(path, &error, ctx);
                return Ok(());
            }
        };
        if let (Kind::File { size, .. } | Kind::Waiting { size, .. }, EntryKind::File) =
            (&kind, &meta.kind)
        {
            self.summary.input_bytes += size;
        }
        let index = match kind {
            Kind::Folder => self.folder(parent, name)?,
            kind => self.push(Item::new(parent, name, kind)),
        };
        if let Some(first) = same_as {
            self.items[index].same_as = Some(first);
            self.items[first].links += 1;
        }
        self.describe(index, &path, &meta, ctx);
        self.summary.entries += 1;
        ctx.finish_entry(&path, Ok(()));
        Ok(())
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        self.move_behind_names(ctx)?;
        let mut areas = Areas::default();
        let mut primary = Tree::primary(&self.items, &mut areas);
        let mut joliet = Tree::joliet(&self.items);

        let mut next = u64::from(self.next_block()?);
        for tree in [&mut primary, &mut joliet] {
            tree.table_block = next;
            next += 2 * tree.table_blocks();
        }
        next = primary.place_folders(&self.items, next);
        areas.settle(next, &mut primary);
        next += (areas.bytes.len() as u64).div_ceil(SECTOR);
        next = joliet.place_folders(&self.items, next);
        next = self.place_waiting(next);
        let end = next + PADDING;
        if u32::try_from(end).is_err() {
            let error = "an ISO image cannot be larger than 8 TiB";
            return Err(Error::unsupported_operation(error));
        }
        for tree in [&primary, &joliet] {
            for table in [
                tree.path_table(u32::to_le_bytes, u16::to_le_bytes),
                tree.path_table(u32::to_be_bytes, u16::to_be_bytes),
            ] {
                self.output.write_all(&table)?;
                self.next_block()?;
            }
        }
        self.write_folders(&primary, ctx)?;
        self.output.write_all(&areas.bytes)?;
        self.next_block()?;
        self.write_folders(&joliet, ctx)?;
        self.write_waiting(ctx)?;
        for _ in 0..PADDING {
            self.output.write_all(&[0; BLOCK])?;
        }

        let label = self.label.clone().unwrap_or_else(|| self.usual_label());
        let created = self.newest.map(long_time);
        let mut descriptors = Vec::with_capacity(DESCRIPTORS * BLOCK);
        for tree in [&primary, &joliet] {
            descriptors.extend(tree.descriptor(end as u32, &label, created));
        }
        descriptors.extend([255, b'C', b'D', b'0', b'0', b'1', 1]);
        descriptors.resize(DESCRIPTORS * BLOCK, 0);
        self.output
            .seek(SeekFrom::Start(FIRST_DESCRIPTOR * SECTOR))?;
        self.output.write_all(&descriptors)?;

        self.summary.output_bytes = self.output.len();
        self.summary.files = self.output.commit()?;
        Ok(self.summary)
    }
}

impl IsoWriter {
    /// The name of the only thing in the image, if there is just one.
    fn usual_label(&self) -> String {
        let mut top = self.items.iter().skip(1).filter(|item| item.parent == 0);
        let name = match (top.next(), top.next()) {
            (Some(item), None) if item.is_folder() => &item.name[..],
            (Some(item), None) => item.name.rsplit_once('.').map_or(&item.name[..], |n| n.0),
            _ => "",
        };
        let name = name.chars().filter(|c| !c.is_control()).take(LONGEST_LABEL);
        let name: String = name.collect();
        match name.trim() {
            "" => "DISC".to_owned(),
            name => name.to_owned(),
        }
    }
}

/// The time in a record, and whether it could be stored as it is.
fn short_time(time: Timestamp) -> ([u8; 7], bool) {
    let utc = TimeZone::UTC.to_datetime(time);
    match u8::try_from(i32::from(utc.year()) - 1900) {
        Ok(year) => {
            let parts = [
                utc.month(),
                utc.day(),
                utc.hour(),
                utc.minute(),
                utc.second(),
            ];
            let [month, day, hour, minute, second] = parts.map(i8::cast_unsigned);
            ([year, month, day, hour, minute, second, 0], true)
        }
        Err(_) if utc.year() < 1900 => ([0, 1, 1, 0, 0, 0, 0], false),
        Err(_) => ([255, 12, 31, 23, 59, 59, 0], false),
    }
}

/// The time in a volume descriptor.
fn long_time(time: Timestamp) -> [u8; 17] {
    let utc = TimeZone::UTC.to_datetime(time);
    let digits = format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}00\0",
        utc.year().clamp(1, 9999),
        utc.month(),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    );
    digits.as_bytes().try_into().unwrap_or(NO_LONG_TIME)
}

const NO_LONG_TIME: [u8; 17] = *b"0000000000000000\0";

fn both_u16(number: u16) -> [u8; 4] {
    let ([a, b], [c, d]) = (number.to_le_bytes(), number.to_be_bytes());
    [a, b, c, d]
}

fn both_u32(number: u32) -> [u8; 8] {
    let ([a, b, c, d], [e, f, g, h]) = (number.to_le_bytes(), number.to_be_bytes());
    [a, b, c, d, e, f, g, h]
}

/// Data that is in the image already.
struct Written<'a> {
    output: &'a mut Output,
    at: u64,
    left: u64,
}

impl Read for Written<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = usize::try_from(self.left).map_or(buf.len(), |left| left.min(buf.len()));
        self.output.read_at(self.at, &mut buf[..len])?;
        self.at += len as u64;
        self.left -= len as u64;
        Ok(len)
    }
}

/// Rock Ridge fields that stay together.
#[derive(Debug, Default)]
struct Fields {
    bytes: Vec<u8>,
    /// Where the number of the block is that has the other fields, if there are any.
    pointer: Option<usize>,
}

/// The Rock Ridge fields that did not fit into the records of their files.
#[derive(Debug, Default)]
struct Areas {
    bytes: Vec<u8>,
    pointers: Vec<usize>,
}

impl Areas {
    /// Join fields as long as there is room. The others get areas of their own, and the
    /// last field in front of each area says where it is. libarchive wants them in the
    /// order in which they follow each other.
    fn join(&mut self, fields: &[Vec<u8>], mut room: usize) -> Fields {
        const POINTER: usize = 28;
        let mut parts = Vec::new();
        let mut rest = fields;
        while total(rest) > room {
            let mut len = 0;
            let fitting = rest.iter().take_while(|field| {
                len += field.len();
                len + POINTER <= room
            });
            let (part, behind) = rest.split_at(fitting.count());
            parts.push(part.concat());
            rest = behind;
            room = BLOCK;
        }
        let mut here = Fields {
            bytes: rest.concat(),
            pointer: None,
        };
        let mut parts = parts.into_iter();
        let Some(first) = parts.next() else {
            return here;
        };
        let last = std::mem::replace(&mut here.bytes, first);
        // Where the pointer to the next area is, `None` for the one in the record.
        let mut before = None;
        let count = parts.len() + 1;
        for (index, mut part) in parts.chain([last]).enumerate() {
            let goes_on = index + 1 < count;
            let len = part.len() + if goes_on { POINTER } else { 0 };
            let used = self.bytes.len() % BLOCK;
            if used + len > BLOCK {
                self.bytes.resize(self.bytes.len() + BLOCK - used, 0);
            }
            let start = self.bytes.len();
            let mut field = vec![b'C', b'E', POINTER as u8, 1];
            field.extend(both_u32((start / BLOCK) as u32));
            field.extend(both_u32((start % BLOCK) as u32));
            field.extend(both_u32(len as u32));
            match before {
                Some(at) => {
                    self.bytes[at..at + POINTER].copy_from_slice(&field);
                    self.pointers.push(at + 4);
                }
                None => {
                    here.pointer = Some(here.bytes.len() + 4);
                    here.bytes.extend(field);
                }
            }
            before = Some(start + part.len());
            part.resize(len, 0);
            self.bytes.extend(part);
        }
        here
    }

    /// Now that the first block of the areas is known, correct all pointers to them.
    fn settle(&mut self, first_block: u64, tree: &mut Tree) {
        // The caller refuses images that are too large.
        let first_block = u32::try_from(first_block).unwrap_or(u32::MAX);
        let settle = |bytes: &mut [u8], pointer: usize| {
            let block = super::both_u32(bytes, pointer).saturating_add(first_block);
            bytes[pointer..pointer + 8].copy_from_slice(&both_u32(block));
        };
        for &pointer in &self.pointers {
            settle(&mut self.bytes, pointer);
        }
        let records = tree.fields.iter_mut().chain([&mut tree.root_fields]);
        for fields in records {
            if let Some(pointer) = fields.pointer {
                settle(&mut fields.bytes, pointer);
            }
        }
    }
}

fn total(fields: &[Vec<u8>]) -> usize {
    fields.iter().map(Vec::len).sum()
}

fn field(signature: [u8; 2], content: &[u8]) -> Vec<u8> {
    let mut field = vec![signature[0], signature[1], 4 + content.len() as u8, 1];
    field.extend(content);
    field
}

/// The longest content of a field that has flags in front of it.
const LONGEST_PART: usize = 250;

/// The attributes that files, links and folders have in common.
fn attributes(item: &Item, links: u32) -> Vec<Vec<u8>> {
    let numbers = [item.full_mode(), links, item.uid, item.gid];
    let mut fields = vec![field(*b"PX", &numbers.map(both_u32).concat())];
    // The time of the last access is left out: making the image changes it, so the next
    // image of the same files would be another one.
    let times = [item.created, item.modified];
    let mut content = vec![0];
    for (bit, time) in times.iter().enumerate() {
        if let Some(time) = time {
            content[0] |= 1 << bit;
            content.extend(time);
        }
    }
    if content.len() > 1 {
        fields.push(field(*b"TF", &content));
    }
    fields
}

fn name_fields(name: &str) -> Vec<Vec<u8>> {
    let count = name.len().div_ceil(LONGEST_PART);
    let parts = name.as_bytes().chunks(LONGEST_PART).enumerate();
    let part = |(index, part): (usize, &[u8])| {
        let goes_on = u8::from(index + 1 < count);
        field(*b"NM", &[&[goes_on], part].concat())
    };
    parts.map(part).collect()
}

fn target_fields(target: &str) -> Vec<Vec<u8>> {
    const GOES_ON: u8 = 1;
    const FOLDER_ITSELF: u8 = 2;
    const FOLDER_ABOVE: u8 = 4;
    const ROOT: u8 = 8;
    let mut parts = Vec::new();
    let mut rest = target;
    if let Some(behind) = target.strip_prefix('/') {
        parts.push((ROOT, ""));
        rest = behind;
    }
    if !rest.is_empty() {
        parts.extend(rest.split('/').map(|part| match part {
            "." => (FOLDER_ITSELF, ""),
            ".." => (FOLDER_ABOVE, ""),
            name => (0, name),
        }));
    }

    let mut fields = Vec::new();
    let mut content = vec![0];
    let mut close = |content: &mut Vec<u8>, goes_on| {
        content[0] = goes_on;
        fields.push(field(*b"SL", &std::mem::replace(content, vec![0])));
    };
    let count = parts.len();
    for (index, (flags, text)) in parts.into_iter().enumerate() {
        let mut text = text.as_bytes();
        // Some programs forget the slash where a field ends together with a component.
        // So a component is divided if the next one would not fit behind it.
        let spare = if index + 1 < count { 3 } else { 0 };
        loop {
            let room = LONGEST_PART + 1 - content.len();
            if text.len() + 2 + spare <= room {
                content.extend([flags, text.len() as u8]);
                content.extend(text);
                break;
            }
            let len = room.saturating_sub(2).min(text.len().saturating_sub(1));
            if len > 0 {
                content.extend([GOES_ON, len as u8]);
                content.extend(&text[..len]);
                text = &text[len..];
            }
            close(&mut content, GOES_ON);
        }
    }
    close(&mut content, 0);
    fields
}

/// What tells that the tree has Rock Ridge fields, in the record of the root folder.
fn announcement() -> [Vec<u8>; 2] {
    const ID: &[u8] = b"RRIP_1991A";
    const DESCRIPTION: &[u8] =
        b"THE ROCK RIDGE INTERCHANGE PROTOCOL PROVIDES SUPPORT FOR POSIX FILE SYSTEM SEMANTICS";
    const SOURCE: &[u8] =
        b"PLEASE CONTACT DISC PUBLISHER FOR SPECIFICATION SOURCE.  SEE PUBLISHER \
        IDENTIFIER IN PRIMARY VOLUME DESCRIPTOR FOR CONTACT INFORMATION.";
    let lengths = [
        ID.len() as u8,
        DESCRIPTION.len() as u8,
        SOURCE.len() as u8,
        1,
    ];
    [
        field(*b"SP", &[0xbe, 0xef, 0]),
        field(*b"ER", &[&lengths[..], ID, DESCRIPTION, SOURCE].concat()),
    ]
}

/// Makes names different from all others in the folder.
#[derive(Default)]
struct Unique<T> {
    taken: HashSet<Vec<T>>,
    /// How many names a shortened one has been used for already.
    used: HashMap<Vec<T>, u32>,
}

impl<T: Copy + Eq + std::hash::Hash + From<u8>> Unique<T> {
    /// The name consists of `stem` and `end`. Its stem is cut if it has more than `limit`
    /// characters or if it needs a number, which comes behind `mark`.
    fn name(
        &mut self,
        stem: &[T],
        end: &[T],
        limit: usize,
        mark: u8,
        cut: fn(&[T], usize) -> &[T],
    ) -> Vec<T> {
        let short = [cut(stem, limit), end].concat();
        if self.taken.insert(short.clone()) {
            return short;
        }
        let used = self.used.entry(short).or_default();
        loop {
            *used += 1;
            let number: Vec<T> = std::iter::once(mark)
                .chain(used.to_string().into_bytes())
                .map(T::from)
                .collect();
            let stem = cut(stem, limit.saturating_sub(number.len()));
            let name = [stem, &number, end].concat();
            if self.taken.insert(name.clone()) {
                return name;
            }
        }
    }
}

fn split_extension(name: &str, longest: usize) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, extension))
            if !stem.is_empty() && (1..=longest).contains(&extension.chars().count()) =>
        {
            (stem, extension)
        }
        _ => (name, ""),
    }
}

/// A name of the primary tree, without the version at its end.
fn short_name(name: &str, is_folder: bool, longest: usize, names: &mut Unique<u8>) -> Vec<u8> {
    let allowed = |text: &str| -> Vec<u8> {
        let letter = |c: char| match c.to_ascii_uppercase() {
            c @ ('A'..='Z' | '0'..='9') => c as u8,
            _ => b'_',
        };
        text.chars().map(letter).collect()
    };
    fn cut(text: &[u8], len: usize) -> &[u8] {
        &text[..text.len().min(len)]
    }
    if is_folder {
        return names.name(&allowed(name), &[], longest, b'_', cut);
    }
    let (stem, extension) = split_extension(name, longest - 8);
    let mut end = allowed(extension);
    let limit = longest - end.len();
    end.insert(0, b'.');
    names.name(&allowed(stem), &end, limit, b'_', cut)
}

/// The characters that the specification of Joliet does not allow.
fn is_not_for_joliet(c: char) -> bool {
    matches!(c, '*' | '/' | ':' | ';' | '?' | '\\') || c.is_control()
}

fn joliet_name(name: &str, names: &mut Unique<u16>) -> Vec<u8> {
    let allowed = |text: &str| -> Vec<u16> {
        let text = text.replace(is_not_for_joliet, "_");
        text.encode_utf16().collect()
    };
    fn cut(text: &[u16], len: usize) -> &[u16] {
        match text.get(..len) {
            // Not between the halves of a character.
            Some([part @ .., 0xd800..=0xdbff]) => part,
            Some(part) => part,
            None => text,
        }
    }
    let (stem, extension) = split_extension(name, 20);
    let mut end = allowed(extension);
    if !end.is_empty() {
        end.insert(0, b'.'.into());
    }
    let limit = LONGEST_JOLIET_NAME - end.len();
    let name = names.name(&allowed(stem), &end, limit, b'~', cut);
    name.into_iter().flat_map(u16::to_be_bytes).collect()
}

/// One of the two trees of folders. Its lists have an element for every item.
struct Tree {
    is_joliet: bool,
    names: Vec<Vec<u8>>,
    /// The Rock Ridge fields for the record of the item in its folder.
    fields: Vec<Fields>,
    /// Those for the record of the root folder itself.
    root_fields: Fields,
    /// What is in a folder, in the order of the names.
    children: Vec<Vec<usize>>,
    /// Folders in the order of the path table: level by level, sorted by the number of
    /// the one above and by name.
    folders: Vec<usize>,
    /// Number of a folder in the path table.
    numbers: Vec<u16>,
    /// First block and length of each folder.
    extents: Vec<(u32, u32)>,
    table_block: u64,
}

impl Tree {
    fn primary(items: &[Item], areas: &mut Areas) -> Self {
        let mut taken: Vec<Unique<u8>> = Vec::new();
        taken.resize_with(items.len(), Unique::default);
        let mut names = vec![ITSELF.to_vec()];
        let mut fields = vec![Fields::default()];
        for item in &items[1..] {
            let is_folder = item.is_folder();
            let first = item.same_as.map_or(item, |first| &items[first]);
            let mut all = attributes(item, first.links);
            all.extend(name_fields(&item.name));
            if let Kind::Link { target } = &item.kind {
                all.extend(target_fields(target));
            }
            let end = if is_folder { 0 } else { 3 };
            let room = |name_len: usize| LONGEST_RECORD - RECORD_HEAD - (name_len | 1);
            // Make room for a long name. The time of the last change is also in the
            // record itself, the others are less important than the name.
            let mut longest = LONGEST_NAME;
            if total(&all) > room(longest + end) {
                longest = SHORT_NAME;
            }
            let is_link = matches!(item.kind, Kind::Link { .. });
            if !is_link && total(&all) > room(longest + end) {
                all.retain(|field| !field.starts_with(b"TF"));
            }
            let mut name = short_name(&item.name, is_folder, longest, &mut taken[item.parent]);
            if !is_folder {
                name.extend(b";1");
            }
            fields.push(areas.join(&all, room(name.len())));
            names.push(name);
        }
        let mut root = attributes(&items[0], items[0].links);
        let [first, last] = announcement();
        root.insert(0, first);
        root.push(last);
        let root = areas.join(&root, LONGEST_RECORD - RECORD_HEAD - 1);
        // Files are sorted by their names first and then by their extensions.
        let key = |name: &Vec<u8>| {
            let stem = name.iter().position(|&b| b == b'.').unwrap_or(name.len());
            (name[..stem].to_vec(), name[stem..].to_vec())
        };
        let keys: Vec<_> = names.iter().map(key).collect();
        Tree::new(items, names, fields, root, |item| keys[item].clone())
    }

    fn joliet(items: &[Item]) -> Self {
        let mut taken: Vec<Unique<u16>> = Vec::new();
        taken.resize_with(items.len(), Unique::default);
        let mut names = vec![ITSELF.to_vec()];
        for item in &items[1..] {
            names.push(joliet_name(&item.name, &mut taken[item.parent]));
        }
        let keys = names.clone();
        let tree = Tree::new(items, names, Vec::new(), Fields::default(), |item| {
            keys[item].clone()
        });
        Tree {
            is_joliet: true,
            ..tree
        }
    }

    fn new<K: Ord>(
        items: &[Item],
        names: Vec<Vec<u8>>,
        fields: Vec<Fields>,
        root_fields: Fields,
        key: impl Fn(usize) -> K,
    ) -> Self {
        let has_links = !fields.is_empty();
        let mut children = vec![Vec::new(); items.len()];
        for (index, item) in items.iter().enumerate().skip(1) {
            if has_links || !matches!(item.kind, Kind::Link { .. }) {
                children[item.parent].push(index);
            }
        }
        for children in &mut children {
            children.sort_by_cached_key(|&child| key(child));
        }
        let mut folders = vec![0];
        let mut numbers = vec![0; items.len()];
        let mut done = 0;
        while let Some(&folder) = folders.get(done) {
            done += 1;
            // The writer does not accept more folders than there are numbers.
            numbers[folder] = u16::try_from(done).unwrap_or(u16::MAX);
            let inside = children[folder].iter().copied();
            folders.extend(inside.filter(|&child| items[child].is_folder()));
        }
        Tree {
            is_joliet: false,
            names,
            fields,
            root_fields,
            children,
            folders,
            numbers,
            extents: vec![(0, 0); items.len()],
            table_block: 0,
        }
    }

    /// Give the folders their places from the given block on. Returns the next free one.
    /// The size of a folder does not depend on the places that are written into it.
    fn place_folders(&mut self, items: &[Item], mut next: u64) -> u64 {
        for index in 0..self.folders.len() {
            let folder = self.folders[index];
            let len = self.folder(items, folder).len() as u64;
            // Too large numbers are refused by the caller, who knows the end.
            let saturated = |number: u64| u32::try_from(number).unwrap_or(u32::MAX);
            self.extents[folder] = (saturated(next), saturated(len));
            next += len / SECTOR;
        }
        next
    }

    /// The complete content of a folder.
    fn folder(&self, items: &[Item], folder: usize) -> Vec<u8> {
        let above = items[folder].parent;
        let mut content = Vec::with_capacity(BLOCK);
        for (name, index) in [(ITSELF, folder), (ABOVE, above)] {
            let fields = match index {
                _ if self.is_joliet => Vec::new(),
                0 if folder == 0 && name == ITSELF => self.root_fields.bytes.clone(),
                _ => attributes(&items[index], items[index].links).concat(),
            };
            append(&mut content, &self.record(items, index, name, &fields));
        }
        for &child in &self.children[folder] {
            let item = &items[child];
            let name = &self.names[child];
            let fields = self
                .fields
                .get(child)
                .map_or(&[][..], |fields| &fields.bytes);
            let (block, size) = match item.kind {
                Kind::File { block, size } => (block, size),
                // The place is not known yet, but the length of the record is.
                Kind::Waiting { size, .. } => (0, size),
                Kind::Folder | Kind::Link { .. } => {
                    append(&mut content, &self.record(items, child, name, fields));
                    continue;
                }
            };
            let mut start = 0;
            loop {
                let len = (size - start).min(LARGEST_EXTENT);
                let goes_on = start + len < size;
                let place = (block + (start / SECTOR) as u32, len as u32);
                let flags = if goes_on { CONTINUED } else { 0 };
                append(&mut content, &record(name, place, item, flags, fields));
                start += len;
                if !goes_on {
                    break;
                }
            }
        }
        content.resize(content.len().next_multiple_of(BLOCK), 0);
        content
    }

    /// The record of a folder or a link.
    fn record(&self, items: &[Item], index: usize, name: &[u8], fields: &[u8]) -> Vec<u8> {
        let flags = if items[index].is_folder() { FOLDER } else { 0 };
        record(name, self.extents[index], &items[index], flags, fields)
    }

    fn table_len(&self) -> u64 {
        let names = self.folders.iter().map(|&folder| self.names[folder].len());
        names.map(|len| 8 + len.next_multiple_of(2) as u64).sum()
    }

    fn table_blocks(&self) -> u64 {
        self.table_len().div_ceil(SECTOR)
    }

    fn path_table(&self, u32_bytes: fn(u32) -> [u8; 4], u16_bytes: fn(u16) -> [u8; 2]) -> Vec<u8> {
        let mut table = Vec::new();
        let mut above = vec![1; self.names.len()];
        for &folder in &self.folders {
            for &child in &self.children[folder] {
                above[child] = self.numbers[folder];
            }
            let name = &self.names[folder];
            table.extend([name.len() as u8, 0]);
            table.extend(u32_bytes(self.extents[folder].0));
            table.extend(u16_bytes(above[folder]));
            table.extend(name);
            table.resize(table.len().next_multiple_of(2), 0);
        }
        table
    }

    fn descriptor(&self, blocks: u32, label: &str, created: Option<[u8; 17]>) -> Vec<u8> {
        const APPLICATION: &str = "BABYDEER";
        let mut descriptor = vec![0; BLOCK];
        let mut put = |at: usize, bytes: &[u8]| {
            descriptor[at..at + bytes.len()].copy_from_slice(bytes);
        };
        let text = |text: &str, len: usize| -> Vec<u8> {
            let mut bytes: Vec<u8> = if self.is_joliet {
                let units = text.encode_utf16().chain(std::iter::repeat(0x20));
                units.take(len / 2).flat_map(u16::to_be_bytes).collect()
            } else {
                let bytes = text.bytes().chain(std::iter::repeat(b' '));
                bytes.take(len).collect()
            };
            bytes.resize(len, 0);
            bytes
        };
        put(0, if self.is_joliet { &[2] } else { &[1] });
        put(1, b"CD001\x01");
        for (at, len) in [
            (8, 32),
            (190, 128),
            (318, 128),
            (446, 128),
            (702, 37),
            (739, 37),
            (776, 37),
        ] {
            put(at, &text("", len));
        }
        if self.is_joliet {
            // Two bytes for each character, all of them allowed.
            put(88, b"%/E");
            put(40, &text(label, 32));
        } else {
            let name = short_name(label, true, LONGEST_LABEL, &mut Unique::default());
            put(40, &text(&String::from_utf8_lossy(&name), 32));
        }
        put(574, &text(APPLICATION, 128));
        put(80, &both_u32(blocks));
        put(120, &both_u16(1));
        put(124, &both_u16(1));
        put(128, &both_u16(SECTOR as u16));
        put(132, &both_u32(self.table_len() as u32));
        let table = self.table_block as u32;
        put(140, &table.to_le_bytes());
        put(148, &(table + self.table_blocks() as u32).to_be_bytes());
        let root = Item::new(0, "", Kind::Folder);
        put(156, &record(ITSELF, self.extents[0], &root, FOLDER, &[]));
        let created = created.unwrap_or(NO_LONG_TIME);
        for (at, time) in [
            (813, created),
            (830, created),
            (847, NO_LONG_TIME),
            (864, NO_LONG_TIME),
        ] {
            put(at, &time);
        }
        put(881, &[1]);
        descriptor
    }
}

/// Add a record to a folder. It must not cross the border of a block.
fn append(folder: &mut Vec<u8>, record: &[u8]) {
    let used = folder.len() % BLOCK;
    if used + record.len() > BLOCK {
        folder.resize(folder.len() + BLOCK - used, 0);
    }
    folder.extend(record);
}

fn record(name: &[u8], (block, len): (u32, u32), item: &Item, flags: u8, fields: &[u8]) -> Vec<u8> {
    let hidden = if item.is_hidden { HIDDEN } else { 0 };
    let mut record = vec![0, 0];
    record.extend(both_u32(block));
    record.extend(both_u32(len));
    record.extend(item.modified.unwrap_or_default());
    record.extend([flags | hidden, 0, 0]);
    record.extend(both_u16(1));
    record.push(name.len() as u8);
    record.extend(name);
    record.resize(record.len().next_multiple_of(2), 0);
    record.extend(fields);
    record.resize(record.len().next_multiple_of(2), 0);
    record[0] = record.len() as u8;
    record
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use babydeer_core::{
        Ctx, Engine, Entry, Metadata,
        format::OpenOptions,
        reader::{Flow, Selection},
        testing::Rng,
        writer::{CreateOptions, EntryData, NewEntry},
    };

    use super::{Areas, BLOCK, CONTINUED, LARGEST_EXTENT, target_fields};

    /// libarchive reads the image from the beginning to the end and never goes back.
    #[test]
    fn areas_follow_each_other() {
        let mut areas = Areas::default();
        areas.join(&target_fields(&"a/".repeat(300)), 100);
        let target = vec!["z".repeat(199); 20].join("/");
        let first = areas.join(&target_fields(&target), 100);
        let mut last = 0;
        let mut found = 0;
        let mut next = first.pointer.map(|pointer| first.bytes[pointer..].to_vec());
        while let Some(pointer) = next {
            let [block, at, len] = [0, 8, 16].map(|at| super::super::both_u32(&pointer, at));
            let start = block as usize * BLOCK + at as usize;
            assert!(start >= last && at as usize + len as usize <= BLOCK);
            last = start + len as usize;
            found += 1;
            let area = &areas.bytes[start..last];
            let field = area[area.len().saturating_sub(28)..].to_vec();
            next = field.starts_with(b"CE").then(|| field[4..].to_vec());
        }
        assert_eq!((found, last), (3, areas.bytes.len()));
    }

    #[test]
    fn large_files_have_several_records() {
        let engine = Engine::new(crate::handlers());
        let ctx = Ctx::default();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("x.iso");
        let largest = LARGEST_EXTENT as usize;
        let lengths = [
            largest - 1,
            largest,
            largest + 1,
            2 * largest,
            3 * largest + 5,
        ];
        // The last one has its content at the end, because its name is too long.
        let names = ["A", "B", "C", "D", &"E".repeat(200)];
        let options = CreateOptions::default();
        let mut writer = engine
            .create(&path, Some("iso"), &options, true, &ctx)
            .unwrap();
        for (name, len) in names.iter().zip(lengths) {
            let entry = NewEntry {
                path: (*name).to_owned(),
                meta: Metadata::default(),
                data: EntryData::Bytes(Rng(len as u64).bytes(len)),
            };
            writer.add(entry, &ctx).unwrap();
        }
        writer.finish(&ctx).unwrap();

        // Flags and first characters of the plain names in the root folder.
        let image = std::fs::read(&path).unwrap();
        let root = u32::from_le_bytes(image[0x8000 + 158..][..4].try_into().unwrap());
        let mut record = &image[root as usize * 2048..][..2048];
        let mut found = Vec::new();
        while record[0] != 0 {
            if record[33] >= b'A' {
                found.push((char::from(record[33]), record[25] & CONTINUED != 0));
            }
            record = &record[usize::from(record[0])..];
        }
        let expected = [
            ('A', false),
            ('B', false),
            ('C', true),
            ('C', false),
            ('D', true),
            ('D', false),
            ('E', true),
            ('E', true),
            ('E', true),
            ('E', false),
        ];
        assert_eq!(found, expected);

        let mut archive = engine.open(&path, &OpenOptions::default(), &ctx).unwrap();
        let mut count = 0;
        let mut check = |entry: &Entry, data: &mut dyn Read| {
            let mut content = Vec::new();
            data.read_to_end(&mut content)?;
            let index = names.iter().position(|name| *name == entry.path).unwrap();
            assert!(content == Rng(lengths[index] as u64).bytes(lengths[index]));
            count += 1;
            Ok(Flow::Continue)
        };
        let reader = archive.reader();
        reader
            .read_entries(&Selection::All, &ctx, &mut check)
            .unwrap();
        assert_eq!(count, names.len());
    }
}
