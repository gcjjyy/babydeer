//! ASAR, the archives with the program of Electron applications.
//!
//! Source: `asar` of the Electron project (<https://github.com/electron/asar>, MIT licence).
//!
//! # Layout
//!
//! | | |
//! |---|---|
//! | 0 u32 | 4, the length of the next number |
//! | 4 u32 | length of what follows up to the data of the files |
//! | 8 u32 | the same without this number |
//! | 12 u32 | length of the list |
//! | 16 | the list in JSON, filled up with zeros to a multiple of 4 |
//!
//! Numbers are little-endian. The list is an object with `files`, which has an object for each
//! name in a folder:
//!
//! * a folder has `files` again;
//! * a link has `link`, its target seen from the top of the archive;
//! * a file has `size` and `offset`, a text with the position of its data behind the list, and
//!   may have `executable` and `integrity`. The latter has the SHA-256 of the content as `hash`
//!   if `algorithm` is `SHA256`. The hashes of its blocks are there for programs that
//!   read only a part.
//! * Files with `unpacked` are not in the archive, but in the folder with the name of the archive
//!   and `.unpacked` next to it, because systems cannot load libraries from an archive. They
//!   are often signed after the list has been made, and are longer then. Whether they are
//!   executable is not in the list.

use std::{
    borrow::Cow,
    fmt,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, ErrorCode, Metadata, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{FileSource, SharedSource, SourceExt},
};
use serde::{
    Deserialize,
    de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor},
};
use sha2::{Digest, Sha256};

use crate::fields::Fields;

const HEADER_LEN: usize = 16;

/// Archives of Electron.
#[derive(Debug)]
pub(crate) struct Asar;

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "asar",
    name: "Electron archive",
    extensions: &["asar"],
    mime_types: &["application/x-asar"],
    write: None,
}];

impl FormatHandler for Asar {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        Header::parse(probe.head)?;
        let is_list = probe.head.get(HEADER_LEN) == Some(&b'{');
        is_list.then_some((&FORMATS[0], Confidence::CERTAIN))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let archive = Archive::open(input, options, ctx)?;
        Ok(Box::new(AsarReader(Arc::new(archive))))
    }
}

struct Header {
    list_len: u32,
    /// Where the data of the files begins.
    data: u64,
}

impl Header {
    fn parse(head: &[u8]) -> Option<Self> {
        let mut fields = Fields(head);
        let (four, outer) = (fields.u32()?, fields.u32()?);
        let (inner, list_len) = (fields.u32()?, fields.u32()?);
        let is_valid = four == 4
            && inner.checked_add(4) == Some(outer)
            && list_len.checked_add(4).is_some_and(|len| len <= inner);
        is_valid.then_some(Header {
            list_len,
            data: 8 + u64::from(outer),
        })
    }
}

/// Where the content of a file is.
enum Place {
    Nowhere,
    Archive(u64),
    /// Next to the archive.
    Folder,
}

struct Item {
    place: Place,
    sha256: Option<String>,
}

struct Archive {
    info: ArchiveInfo,
    entries: Vec<Entry>,
    items: Vec<Item>,
    data: SharedSource,
    /// The folder with the files that are not in the archive.
    folder: Option<PathBuf>,
}

impl Archive {
    fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let source = &input.source;
        let header = Header::parse(&source.read_vec_at(0, HEADER_LEN)?);
        let header =
            header.ok_or_else(|| Error::corrupt("the header of the archive is damaged"))?;
        let list_len = u64::from(header.list_len);
        ctx.limits().check_decoder_memory(list_len)?;
        let list = source.read_vec_at(HEADER_LEN as u64, header.list_len as usize)?;

        let mut archive = Archive {
            info: ArchiveInfo {
                format: FORMATS[0].id.to_owned(),
                ..ArchiveInfo::default()
            },
            entries: Vec::new(),
            items: Vec::new(),
            data: source.slice(header.data.min(source.size()), {
                source.size().saturating_sub(header.data)
            })?,
            folder: input.path.map(|path| {
                let mut name = path.into_os_string();
                name.push(".unpacked");
                name.into()
            }),
        };
        let mut lister = Lister {
            archive: &mut archive,
            is_lenient: options.lenient,
            path_bytes: 0,
            failure: None,
            ctx,
        };
        let mut json = serde_json::Deserializer::from_slice(&list);
        let result = Node(&mut lister, None).deserialize(&mut json);
        if let Some(error) = lister.failure {
            return Err(error);
        }
        match result {
            Ok(Some(_)) => return Err(Error::corrupt("the archive has no list of files")),
            Ok(None) => {}
            Err(_) if options.lenient && !archive.entries.is_empty() => {
                archive.info.damaged = true;
            }
            Err(e) => {
                let message = format!("the list of files is damaged: {e}");
                return Err(Error::corrupt(message));
            }
        }
        Ok(archive)
    }

    /// Find a file that is next to the archive.
    fn unpacked(&self, path: &str) -> Result<PathBuf> {
        let missing = || {
            let message =
                "the file is not in the archive, but in a folder next to it that is missing";
            Error::new(ErrorCode::MissingVolume, message)
        };
        let folder = self.folder.as_deref().ok_or_else(missing)?;
        let is_plain = |part: Component<'_>| matches!(part, Component::Normal(_));
        if !Path::new(path).components().all(is_plain) {
            let message = "the file is outside of the folder of the archive";
            return Err(Error::new(ErrorCode::UnsafePath, message));
        }
        // Links could lead to any file of the computer.
        let (Ok(top), Ok(file)) = (folder.canonicalize(), folder.join(path).canonicalize()) else {
            return Err(missing());
        };
        if !file.starts_with(&top) {
            let message = "the file is a link that leads out of the folder of the archive";
            return Err(Error::new(ErrorCode::UnsafePath, message));
        }
        if !file.is_file() {
            return Err(missing());
        }
        Ok(file)
    }

    /// Correct what the list says about a file next to the archive, if it is there. What was
    /// signed later has another hash than the one in the list.
    fn look_at_unpacked(&self, path: &str, entry: &mut Entry, item: &mut Item) {
        let metadata = self.unpacked(path).map(|file| file.metadata());
        let Ok(Ok(metadata)) = metadata else {
            return;
        };
        if entry.size != Some(metadata.len()) {
            entry.size = Some(metadata.len());
            entry.packed_size = entry.size;
            item.sha256 = None;
        }
        #[cfg(unix)]
        if std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o100 != 0 {
            entry.meta.unix_mode = Some(0o755);
        }
    }

    fn content(&self, index: usize) -> Result<Box<dyn Read + '_>> {
        let (entry, item) = (&self.entries[index], &self.items[index]);
        let size = entry.size.unwrap_or(0);
        let data = match item.place {
            Place::Nowhere => return Ok(Box::new(io::empty())),
            Place::Archive(at) => self.data.cursor_at(at, size),
            Place::Folder => FileSource::shared(self.unpacked(&entry.path)?)?.cursor(),
        };
        let data = VerifyingReader::new(data, Some(size), None);
        Ok(match item.sha256.clone() {
            None => Box::new(data),
            Some(expected) => Box::new(Hashed {
                inner: data,
                hash: Sha256::new(),
                expected,
            }),
        })
    }
}

/// Compares the SHA-256 at the end.
struct Hashed<R> {
    inner: R,
    hash: Sha256,
    expected: String,
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        if n == 0 && !buf.is_empty() {
            let hash = self.hash.clone().finalize();
            let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
            if !hash.eq_ignore_ascii_case(&self.expected) {
                return Err(Error::checksum("the SHA-256 of the file is wrong").into());
            }
        }
        Ok(n)
    }
}

/// Makes entries of the list while it is read. The list is not kept in any other form, as that
/// can take up a hundred times as much memory.
struct Lister<'a> {
    archive: &'a mut Archive,
    is_lenient: bool,
    path_bytes: u64,
    /// Why reading was given up, if it was not because of the list itself.
    failure: Option<Error>,
    ctx: &'a Ctx,
}

impl Lister<'_> {
    fn add(&mut self, path: &str, (mut entry, mut item): (Entry, Item)) -> Result<()> {
        self.ctx.check_cancelled()?;
        self.path_bytes += path.len() as u64;
        self.ctx.limits().check_decoder_memory(self.path_bytes)?;
        entry.index = self.archive.entries.len();
        self.ctx.limits().check_entries(entry.index as u64 + 1)?;
        if let Place::Folder = item.place {
            self.archive.look_at_unpacked(path, &mut entry, &mut item);
        }
        path.clone_into(&mut entry.path);
        self.archive.entries.push(entry);
        self.archive.items.push(item);
        Ok(())
    }

    fn add_file(&mut self, path: &str, fields: &FileFields) -> Result<()> {
        match file_entry(path, fields) {
            Some(found) => self.add(path, found),
            None if self.is_lenient => {
                self.archive.info.damaged = true;
                Ok(())
            }
            None => Err(Error::corrupt("the list of files is damaged").with_entry(path)),
        }
    }

    fn give_up<E: de::Error>(&mut self, error: Error) -> E {
        self.failure = Some(error);
        E::custom("reading was given up")
    }
}

/// The object of a file or folder with this path, or the list as a whole. The result is what
/// it says about a file, `None` if it was a folder.
struct Node<'l, 'a>(&'l mut Lister<'a>, Option<&'l str>);

impl<'de> DeserializeSeed<'de> for Node<'_, '_> {
    type Value = Option<FileFields>;

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<Self::Value, D::Error> {
        json.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Node<'_, '_> {
    type Value = Option<FileFields>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a file or folder")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Node(lister, path) = self;
        let mut fields = FileFields::default();
        let mut is_folder = false;
        while let Some(name) = map.next_key::<Cow<'_, str>>()? {
            match &*name {
                "files" if !is_folder => {
                    is_folder = true;
                    if let Some(path) = path {
                        let added = lister.add(path, folder_entry());
                        added.map_err(|e| lister.give_up(e))?;
                    }
                    map.next_value_seed(Names(lister, path.unwrap_or_default()))?;
                }
                "size" => fields.size = map.next_value()?,
                "offset" => fields.offset = map.next_value()?,
                "link" => fields.link = Some(map.next_value()?),
                "unpacked" => fields.is_unpacked = map.next_value::<Scalar>()?.is_true(),
                "executable" => fields.is_executable = map.next_value::<Scalar>()?.is_true(),
                "integrity" => {
                    fields.integrity = map.next_value::<Option<_>>()?.unwrap_or_default();
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok((!is_folder).then_some(fields))
    }
}

/// The names in the folder with this path.
struct Names<'l, 'a>(&'l mut Lister<'a>, &'l str);

impl<'de> DeserializeSeed<'de> for Names<'_, '_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<(), D::Error> {
        json.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Names<'_, '_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the names in a folder")
    }

    /// Folders are not nested deeper than the parser allows.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let Names(lister, folder) = self;
        while let Some(name) = map.next_key::<Cow<'_, str>>()? {
            let path = match folder {
                "" => name.into_owned(),
                _ => format!("{folder}/{name}"),
            };
            if let Some(fields) = map.next_value_seed(Node(lister, Some(&path)))? {
                let added = lister.add_file(&path, &fields);
                added.map_err(|e| lister.give_up(e))?;
            }
        }
        Ok(())
    }
}

/// What the list says about a file.
#[derive(Default)]
struct FileFields {
    size: Scalar,
    offset: Scalar,
    link: Option<Scalar>,
    is_unpacked: bool,
    is_executable: bool,
    integrity: Integrity,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Integrity {
    algorithm: Scalar,
    hash: Scalar,
}

/// A value without any parts. All others are damaged and not kept.
#[derive(Default)]
enum Scalar {
    #[default]
    Other,
    True,
    Number(u64),
    Text(String),
}

impl Scalar {
    fn is_true(&self) -> bool {
        matches!(self, Scalar::True)
    }

    fn number(&self) -> Option<u64> {
        match self {
            Scalar::Number(number) => Some(*number),
            _ => None,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Scalar::Text(text) => Some(text),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(json: D) -> Result<Self, D::Error> {
        json.deserialize_any(ScalarVisitor)
    }
}

struct ScalarVisitor;

impl<'de> Visitor<'de> for ScalarVisitor {
    type Value = Scalar;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Scalar, E> {
        Ok(if value { Scalar::True } else { Scalar::Other })
    }

    fn visit_u64<E>(self, value: u64) -> Result<Scalar, E> {
        Ok(Scalar::Number(value))
    }

    fn visit_i64<E>(self, _: i64) -> Result<Scalar, E> {
        Ok(Scalar::Other)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Scalar, E> {
        Ok(Scalar::Other)
    }

    fn visit_unit<E>(self) -> Result<Scalar, E> {
        Ok(Scalar::Other)
    }

    fn visit_str<E>(self, value: &str) -> Result<Scalar, E> {
        Ok(Scalar::Text(value.to_owned()))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut list: A) -> Result<Scalar, A::Error> {
        while list.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Scalar::Other)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Scalar, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Scalar::Other)
    }
}

fn folder_entry() -> (Entry, Item) {
    let entry = Entry {
        meta: Metadata {
            kind: EntryKind::Directory,
            ..Metadata::default()
        },
        ..Entry::default()
    };
    let item = Item {
        place: Place::Nowhere,
        sha256: None,
    };
    (entry, item)
}

fn file_entry(path: &str, fields: &FileFields) -> Option<(Entry, Item)> {
    if let Some(target) = &fields.link {
        let (mut entry, item) = folder_entry();
        entry.meta.kind = EntryKind::Symlink {
            target: relative(path, target.text()?),
        };
        return Some((entry, item));
    }
    let size = fields.size.number()?;
    let place = match &fields.offset {
        _ if fields.is_unpacked => Place::Folder,
        Scalar::Text(offset) => Place::Archive(offset.parse().ok()?),
        offset => Place::Archive(offset.number()?),
    };
    let Integrity { algorithm, hash } = &fields.integrity;
    let sha256 = hash.text().filter(|_| algorithm.text() == Some("SHA256"));
    let mode = if fields.is_executable { 0o755 } else { 0o644 };
    let entry = Entry {
        meta: Metadata {
            unix_mode: Some(mode),
            ..Metadata::default()
        },
        size: Some(size),
        packed_size: Some(size),
        method: Some("Store".to_owned()),
        ..Entry::default()
    };
    let sha256 = sha256.map(str::to_owned);
    Some((entry, Item { place, sha256 }))
}

/// The target of the link `path` as links have it, seen from the folder of the link.
fn relative(path: &str, target: &str) -> String {
    let mut folders: Vec<&str> = path.split('/').collect();
    folders.pop();
    let target: Vec<&str> = target.split(['/', '\\']).collect();
    let pairs = folders.iter().zip(&target);
    let common = pairs.take_while(|(a, b)| a == b).count();
    // The last part is the name of the target, even if it is one of the folders.
    let common = common.min(target.len().saturating_sub(1));
    let up = folders[common..].iter().map(|_| "..");
    let parts: Vec<&str> = up.chain(target[common..].iter().copied()).collect();
    parts.join("/")
}

struct AsarReader(Arc<Archive>);

impl ArchiveReader for AsarReader {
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
        let all = 0..archive.entries.len();
        let mut wanted: Vec<usize> = all.filter(|&index| selection.contains(index)).collect();
        wanted.sort_by_key(|&index| match archive.items[index].place {
            Place::Archive(at) => at,
            _ => 0,
        });
        for index in wanted {
            ctx.check_cancelled()?;
            let data = archive.content(index);
            if deliver(sink, &archive.entries[index], data)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(AsarReader(Arc::clone(&self.0))))
    }

    fn block(&self, index: usize) -> usize {
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_seen_from_their_folder() {
        assert_eq!(relative("link", "a/b"), "a/b");
        assert_eq!(relative("a/link", "a/b"), "b");
        assert_eq!(relative("a/x/link", "a/b/c"), "../b/c");
        assert_eq!(relative("a/x/link", "a"), "../../a");
        assert_eq!(relative("a/link", "b"), "../b");
    }
}
