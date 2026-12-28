//! The table of contents of a XAR archive.

use std::collections::HashMap;

use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result, charset::CodePage, time::Timestamp,
};
use base64::Engine as _;
use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};

use super::{Digest, Expected};

const MAX_DEPTH: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Encoding {
    Stored,
    /// Both zlib and gzip are called so.
    Gzip,
    Bzip2,
    /// In the old format or in that of xz.
    Lzma,
    Unknown(String),
    /// It should be that of another file, which does not exist.
    Missing,
}

/// Where the data of a file is.
#[derive(Clone, Debug)]
pub(super) struct Data {
    /// Position on the heap.
    pub at: u64,
    pub len: u64,
    pub encoding: Encoding,
    pub packed_digest: Option<Expected>,
    pub digest: Option<Expected>,
    size: u64,
}

impl Default for Data {
    fn default() -> Self {
        Data {
            at: 0,
            len: 0,
            encoding: Encoding::Stored,
            packed_digest: None,
            digest: None,
            size: 0,
        }
    }
}

/// What the table says about a file, as far as it has been read.
#[derive(Default)]
struct File {
    /// The number of the folder it is in, which comes before it.
    parent: Option<usize>,
    id: String,
    name: Option<String>,
    kind: Option<String>,
    /// The attribute of the kind.
    original: Option<String>,
    target: Option<String>,
    meta: Metadata,
    data: Option<Data>,
}

#[derive(Default)]
pub(super) struct Toc {
    files: Vec<File>,
    /// Kind, position and length of the checksum of the table.
    pub checksum: Option<(Digest, u64, u64)>,
}

/// An element that has begun.
struct Open {
    name: String,
    /// The most important attribute of it.
    attribute: Option<String>,
}

impl Open {
    fn new(tag: &BytesStart<'_>) -> Self {
        let name = tag.name().as_ref().to_owned();
        let wanted = match name.as_str() {
            "file" => "id",
            "name" => "enctype",
            "type" => "link",
            _ => "style",
        };
        let attribute = tag.try_get_attribute(wanted).ok().flatten();
        let attribute = attribute
            .and_then(|attribute| attribute.normalized_value(XmlVersion::Implicit1_0).ok());
        Open {
            attribute: attribute.map(|value| value.into_owned()),
            name,
        }
    }
}

impl Toc {
    /// Read the table. After an error everything before it is known.
    pub fn read(&mut self, text: &str, ctx: &Ctx) -> Result<()> {
        let broken = || Error::corrupt("the table of contents is damaged");
        let mut reader = Reader::from_str(text);
        reader.config_mut().expand_empty_elements = true;
        let mut open: Vec<Open> = Vec::new();
        // The files that have begun, and how many elements were open before each.
        let mut files: Vec<(usize, usize)> = Vec::new();
        let mut content = String::new();
        loop {
            match reader.read_event().map_err(|e| broken().with_source(e))? {
                Event::Start(tag) => {
                    let element = Open::new(&tag);
                    // Attributes of files have files of their own, so to speak.
                    let is_in_data = files
                        .last()
                        .is_some_and(|(_, depth)| open.len() > depth + 1);
                    if element.name == "file" && !is_in_data {
                        self.files.push(File {
                            parent: files.last().map(|(index, _)| *index),
                            id: element.attribute.clone().unwrap_or_default(),
                            ..File::default()
                        });
                        files.push((self.files.len() - 1, open.len()));
                        ctx.limits().check_entries(self.files.len() as u64)?;
                        if self.files.len().is_multiple_of(1024) {
                            ctx.check_cancelled()?;
                        }
                    }
                    if open.len() == MAX_DEPTH {
                        return Err(Error::corrupt("the folders are nested too deeply"));
                    }
                    open.push(element);
                    content.clear();
                }
                Event::Text(text) => content.push_str(&text.xml10_content()),
                Event::CData(text) => content.push_str(&text.xml10_content()),
                Event::GeneralRef(name) => {
                    let character = match name.resolve_char_ref() {
                        Ok(Some(character)) => Some(character),
                        _ => match &*name.xml10_content() {
                            "amp" => Some('&'),
                            "lt" => Some('<'),
                            "gt" => Some('>'),
                            "quot" => Some('"'),
                            "apos" => Some('\''),
                            _ => None,
                        },
                    };
                    content.push(character.ok_or_else(broken)?);
                }
                Event::End(_) => {
                    let element = open.pop().ok_or_else(broken)?;
                    match files.last() {
                        Some(&(index, depth)) if open.len() > depth => {
                            let inside: Vec<&str> =
                                open[depth + 1..].iter().map(|e| e.name.as_str()).collect();
                            let file = &mut self.files[index];
                            file.set(&inside, &element, &content).ok_or_else(broken)?;
                        }
                        Some(_) => {
                            files.pop();
                        }
                        None => self.set(&open, &element, &content),
                    }
                    content.clear();
                }
                Event::Eof => break,
                _ => {}
            }
        }
        match open.is_empty() && (!self.files.is_empty() || text.contains("<toc")) {
            true => Ok(()),
            false => Err(broken()),
        }
    }

    /// Something about the archive itself.
    fn set(&mut self, open: &[Open], element: &Open, content: &str) {
        let inside: Vec<&str> = open.iter().map(|e| e.name.as_str()).collect();
        let ["xar", "toc", "checksum"] = inside[..] else {
            return;
        };
        let style = open.last().and_then(|e| e.attribute.as_deref());
        let Some(digest) = style.and_then(Digest::new) else {
            return;
        };
        let (_, at, len) = self.checksum.get_or_insert((digest, 0, 0));
        match (element.name.as_str(), content.trim().parse()) {
            ("offset", Ok(number)) => *at = number,
            ("size", Ok(number)) => *len = number,
            _ => {}
        }
    }

    /// The entries, and where their data is.
    pub fn finish(self, ctx: &Ctx) -> Result<(Vec<Entry>, Vec<Option<Data>>)> {
        let ids = self.files.iter().enumerate();
        let ids: HashMap<String, usize> = ids.map(|(i, file)| (file.id.clone(), i)).collect();
        // Several names of a file: which one has the data, and which one comes first.
        let owner_of = |index: usize, file: &File| {
            let is_link = file.kind.as_deref() == Some("hardlink");
            match file.original.as_deref().filter(|_| is_link) {
                None | Some("original") => Some(index),
                Some(id) => ids.get(id).copied(),
            }
        };
        let owners = self.files.iter().enumerate();
        let owners: Vec<Option<usize>> = owners.map(|(i, file)| owner_of(i, file)).collect();
        let has_data = |index: usize| {
            let kind = self.files[index].kind.as_deref();
            owners[index] == Some(index) && matches!(kind, None | Some("file" | "hardlink"))
        };
        let owners: Vec<Option<usize>> = owners
            .iter()
            .map(|owner| owner.filter(|&index| has_data(index)))
            .collect();
        let mut first_of: HashMap<usize, usize> = HashMap::new();
        for (index, owner) in owners.iter().enumerate() {
            if let Some(owner) = owner {
                first_of.entry(*owner).or_insert(index);
            }
        }

        let mut entries: Vec<Entry> = Vec::with_capacity(self.files.len());
        let mut data: Vec<Option<Data>> = self.files.iter().map(|file| file.data.clone()).collect();
        let mut path_bytes = 0;
        for (index, file) in self.files.into_iter().enumerate() {
            let name = file.name.unwrap_or_default();
            let path = match file.parent.and_then(|parent| entries.get(parent)) {
                Some(parent) => format!("{}/{name}", parent.path),
                None => name,
            };
            path_bytes += path.len() as u64;
            ctx.limits().check_decoder_memory(path_bytes)?;
            let mut entry = Entry {
                index,
                path,
                meta: file.meta,
                ..Entry::default()
            };
            entry.meta.kind = match file.kind.as_deref() {
                Some("directory") => EntryKind::Directory,
                Some("symlink") => EntryKind::Symlink {
                    target: file.target.unwrap_or_default(),
                },
                Some("file" | "hardlink") | None => EntryKind::File,
                Some(_) => EntryKind::Special,
            };
            if entry.is_file() {
                let owner = owners[index];
                let first = owner.and_then(|owner| first_of.get(&owner).copied());
                match first.filter(|&first| first < index) {
                    Some(first) => {
                        let target = entries[first].path.clone();
                        entry.meta.kind = EntryKind::Hardlink { target };
                        data[index] = None;
                    }
                    None if owner.is_none() => {
                        data[index] = Some(Data {
                            encoding: Encoding::Missing,
                            ..Data::default()
                        });
                    }
                    None => {
                        // The first name gets the data, even if it belongs to a later one.
                        if let Some(owner) = owner.filter(|&owner| owner != index) {
                            data[index] = data[owner].clone();
                        }
                        let found = data[index].as_ref();
                        entry.size = Some(found.map_or(0, |data| data.size));
                        entry.packed_size = Some(found.map_or(0, |data| data.len));
                        let method = found.map_or(&Encoding::Stored, |data| &data.encoding);
                        entry.method = Some(match method {
                            Encoding::Stored => "Store".to_owned(),
                            Encoding::Gzip => "Deflate".to_owned(),
                            Encoding::Bzip2 => "BZip2".to_owned(),
                            Encoding::Lzma => "LZMA".to_owned(),
                            Encoding::Unknown(name) => name.clone(),
                            Encoding::Missing => "Store".to_owned(),
                        });
                    }
                }
            } else {
                data[index] = None;
            }
            entries.push(entry);
        }
        Ok((entries, data))
    }
}

impl File {
    /// Take over what an element says. `inside` are those it is in, below the file.
    fn set(&mut self, inside: &[&str], element: &Open, content: &str) -> Option<()> {
        let text = content.trim();
        let number = || text.parse::<u64>().ok();
        let id = || text.parse::<u32>().ok();
        let attribute = element.attribute.as_deref();
        match (inside, element.name.as_str()) {
            // Damaged files have some of them twice.
            ([], "name") if self.name.is_none() => {
                self.name = Some(match attribute {
                    Some("base64") => {
                        let bytes = base64::engine::general_purpose::STANDARD.decode(text);
                        CodePage::UTF_8.decode(&bytes.ok()?)
                    }
                    _ => content.to_owned(),
                });
            }
            ([], "type") if self.kind.is_none() => {
                self.kind = Some(text.to_owned());
                self.original = element.attribute.clone();
            }
            ([], "link") => self.target = Some(content.to_owned()),
            ([], "mode") => {
                let mode = u32::from_str_radix(text, 8).ok();
                self.meta.unix_mode = mode.map(|mode| mode & 0o7777);
            }
            ([], "uid") => self.meta.uid = id(),
            ([], "gid") => self.meta.gid = id(),
            ([], "user") => self.meta.user = Some(text.to_owned()),
            ([], "group") => self.meta.group = Some(text.to_owned()),
            ([], "mtime") => self.meta.modified = time(text),
            ([], "atime") => self.meta.accessed = time(text),
            ([], "data") => {
                self.data.get_or_insert_default();
            }
            (["data"], name) => {
                let data = self.data.get_or_insert_default();
                match name {
                    "offset" => data.at = number()?,
                    "length" => data.len = number()?,
                    "size" => data.size = number()?,
                    "encoding" => data.encoding = encoding(attribute.unwrap_or_default()),
                    "archived-checksum" => data.packed_digest = expected(attribute, text)?,
                    "extracted-checksum" => data.digest = expected(attribute, text)?,
                    _ => {}
                }
            }
            _ => {}
        }
        Some(())
    }
}

fn encoding(style: &str) -> Encoding {
    match style {
        "application/octet-stream" | "" => Encoding::Stored,
        "application/x-gzip" | "application/zlib" => Encoding::Gzip,
        "application/x-bzip2" => Encoding::Bzip2,
        "application/x-lzma" | "application/x-xz" => Encoding::Lzma,
        other => Encoding::Unknown(other.to_owned()),
    }
}

/// `Some(None)` if the file has no checksum of a known kind.
fn expected(style: Option<&str>, text: &str) -> Option<Option<Expected>> {
    let Some(digest) = style.and_then(Digest::new) else {
        return Some(None);
    };
    let digits = text.as_bytes().as_chunks::<2>().0.iter();
    let value = digits.map(|pair| {
        let digit = |byte: u8| char::from(byte).to_digit(16);
        Some((digit(pair[0])? << 4 | digit(pair[1])?) as u8)
    });
    let value = value.collect::<Option<Vec<u8>>>()?;
    Some(Some(Expected { digest, value }))
}

/// Times are in UTC; some programs forget to say so.
fn time(text: &str) -> Option<Timestamp> {
    let text = text.trim_end_matches('Z');
    format!("{text}Z").parse().ok()
}
