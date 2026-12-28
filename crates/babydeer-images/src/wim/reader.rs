//! Opening image files, and reading what is in them.

use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, ErrorCode, Result,
    format::{Input, OpenOptions},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{FileSource, SharedSource},
};
use sha1::{Digest, Sha1};

use super::{
    image::{Data, Files, target},
    names::{Description, descriptions, is_encrypted, summary},
    resource::{ChunkId, Method, SolidCache, SolidReader},
    table::{Blob, Hash, Header, Resources},
};
use crate::volume::{Name, Volume};

/// Targets of links are short.
const LONGEST_TARGET: u64 = 64 << 10;

struct Image {
    info: ArchiveInfo,
    entries: Vec<Entry>,
    data: Vec<Data>,
    resources: Resources,
    /// Why some resources are not known, if parts are missing.
    missing: Option<Error>,
}

struct WimReader {
    image: Arc<Image>,
    cache: SolidCache,
}

pub(super) fn open(
    input: &Input,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<Box<dyn ArchiveReader>> {
    let lenient = options.lenient;
    let header = Header::read(&input.source)?;
    let xml = match header.text(&input.source, ctx) {
        Ok(xml) => utf16(&xml),
        // The names of the images are not that important.
        Err(e) if e.is_fatal() => return Err(e),
        Err(_) => String::new(),
    };
    if is_encrypted(&xml) {
        let message = "this Windows image is encrypted by Microsoft";
        return Err(Error::unsupported_format(message));
    }
    let mut resources = Resources::default();
    let parts = find_parts(input, &header)?;
    let mut volumes = Vec::new();
    let mut missing = None;
    for (path, part) in parts {
        match part {
            Some((header, source)) => {
                match resources.add(&header, &source, lenient, ctx) {
                    Err(e) if lenient && !e.is_fatal() => resources.damaged = true,
                    result => result?,
                }
                volumes.extend(path);
            }
            None => {
                let error = missing_part(path);
                ctx.warn("missing_volume", error.message(), None);
                missing.get_or_insert(error);
            }
        }
    }
    if resources.images.is_empty()
        && let Some(error) = missing
    {
        return Err(error);
    }

    let descriptions = descriptions(&xml);
    let mut files = Files::default();
    for (index, image) in resources.images.iter().enumerate() {
        let folder = (resources.images.len() > 1).then(|| folder_name(index + 1, &descriptions));
        let result = image
            .read(ctx)
            .and_then(|list| files.add(&list, folder, lenient, ctx));
        match result {
            Err(e) if lenient && !e.is_fatal() => files.damaged = true,
            result => result?,
        }
    }
    if files.streams > 0 {
        let message = format!("{} alternate data streams are left out", files.streams);
        ctx.warn("skipped_streams", message, None);
    }

    let mut image = Image {
        info: ArchiveInfo {
            format: "wim".to_owned(),
            variant: Some(variant(&header, &resources)),
            comment: summary(&descriptions),
            solid: resources
                .groups
                .iter()
                .any(|group| !group.resources.is_empty()),
            volumes,
            damaged: files.damaged || resources.damaged,
            ..ArchiveInfo::default()
        },
        entries: Vec::new(),
        data: Vec::new(),
        resources,
        missing,
    };
    let targets = image.targets(&files.data, ctx)?;
    for (node, data) in files.nodes.iter_mut().zip(&mut files.data) {
        match data {
            Data::Content(hash) => {
                let blob = image.resources.blobs.get(hash);
                let (size, packed, method) = blob.map_or((None, None, None), |blob| {
                    let (size, packed, method) = image.describe(blob);
                    (Some(size), packed, Some(method.name()))
                });
                (node.size, node.packed_size, node.method) = (size, packed, method);
            }
            Data::Target(hash, _) => match targets.get(hash) {
                Some(Some(target)) => node.target = Some(Name::Text(target.clone())),
                Some(None) => node.meta.kind = EntryKind::Special,
                // Whoever reads this entry gets to know the reason.
                None => {
                    node.meta.kind = EntryKind::File;
                    *data = Data::Content(*hash);
                }
            },
            Data::Nothing if node.meta.kind == EntryKind::File => node.size = Some(0),
            _ => {}
        }
    }
    let volume = Volume::new(image.info, files.nodes, options, ctx)?;
    (image.info, image.entries) = (volume.info, volume.entries);
    image.data = files.data;
    // Windows has many files several times, but their content is stored only once.
    let mut seen = HashSet::new();
    for entry in &mut image.entries {
        if let Data::Content(hash) = image.data[entry.index] {
            let blob = image.resources.blobs.get(&hash);
            if matches!(blob, Some(Blob::Solid { .. })) || !seen.insert(hash) {
                entry.packed_size = None;
            }
        }
    }
    Ok(Box::new(WimReader {
        image: Arc::new(image),
        cache: SolidCache::default(),
    }))
}

fn utf16(data: &[u8]) -> String {
    let units = data.as_chunks::<2>().0.iter();
    let units: Vec<u16> = units.map(|unit| u16::from_le_bytes(*unit)).collect();
    String::from_utf16_lossy(units.strip_prefix(&[0xfeff]).unwrap_or(&units))
}

fn folder_name(number: usize, descriptions: &[Description]) -> String {
    let description = descriptions.iter().find(|image| image.number == number);
    match description.filter(|image| !image.name.is_empty()) {
        Some(image) => format!("{number} {}", image.name.replace(['/', '\\'], "_")),
        None => number.to_string(),
    }
}

fn variant(header: &Header, resources: &Resources) -> String {
    let solid = resources.groups.iter().flat_map(|group| &group.resources);
    let methods = solid.map(|(_, resource)| resource.method());
    let method = methods.max_by_key(|method| *method != Method::Store);
    match method {
        Some(method) => format!("ESD, {}", method.name()),
        None => format!(
            "WIM {}.{}, {}",
            header.version >> 16,
            header.version >> 8 & 0xff,
            header.method.name()
        ),
    }
}

/// A part of a set that was found.
type Part = Option<(Header, SharedSource)>;

/// All parts of a split image with their paths, in their order.
fn find_parts(input: &Input, header: &Header) -> Result<Vec<(Option<PathBuf>, Part)>> {
    let this = (
        input.path.clone(),
        Some((header.clone(), Arc::clone(&input.source))),
    );
    if header.parts <= 1 {
        return Ok(vec![this]);
    }
    let mut parts = Vec::new();
    let first = input
        .path
        .as_deref()
        .and_then(|path| first_part(path, header.part));
    for number in 1..=header.parts {
        if number == header.part {
            parts.push(this.clone());
            continue;
        }
        let path = first.as_ref().map(|first| part_path(first, number));
        let source = path.as_deref().filter(|path| path.is_file());
        let source = source.map(FileSource::shared).transpose()?;
        let part = source.and_then(|source| Some((Header::read(&source).ok()?, source)));
        let belongs =
            |(other, _): &(Header, SharedSource)| other.guid == header.guid && other.part == number;
        parts.push((path, part.filter(belongs)));
    }
    Ok(parts)
}

/// `name3.swm` → `name.swm`
fn first_part(path: &Path, number: u16) -> Option<PathBuf> {
    if number == 1 {
        return Some(path.to_owned());
    }
    let stem = path.file_stem()?.to_str()?;
    let stem = stem.strip_suffix(&number.to_string())?;
    let extension = path.extension().unwrap_or_default().to_str()?;
    Some(path.with_file_name(format!("{stem}.{extension}")))
}

fn part_path(first: &Path, number: u16) -> PathBuf {
    let mut name = first.file_stem().unwrap_or_default().to_owned();
    if number > 1 {
        name.push(number.to_string());
    }
    name.push(".");
    name.push(first.extension().unwrap_or_default());
    first.with_file_name(name)
}

fn missing_part(path: Option<PathBuf>) -> Error {
    let name = path.as_deref().and_then(Path::file_name);
    let Some((path, name)) = path.as_ref().zip(name) else {
        return Error::new(ErrorCode::MissingVolume, "a part of the image is missing");
    };
    let message = format!("the part {} of the image is missing", name.display());
    Error::new(ErrorCode::MissingVolume, message).with_path(path)
}

impl Image {
    /// Size, packed size and method.
    fn describe(&self, blob: &Blob) -> (u64, Option<u64>, Method) {
        match *blob {
            Blob::Alone(number) => {
                let resource = &self.resources.alone[number];
                (resource.size, Some(resource.len), resource.method)
            }
            Blob::Solid { group, size, .. } => {
                let method = self.resources.groups[group].resources.first();
                let method = method.map_or(Method::Store, |(_, first)| first.method());
                (size, None, method)
            }
        }
    }

    /// Where the links lead to, by the hash of their data. `None` stands for data that makes no
    /// sense; data that cannot be read is missing.
    fn targets(&self, data: &[Data], ctx: &Ctx) -> Result<HashMap<Hash, Option<String>>> {
        let mut wanted: HashMap<Hash, bool> = HashMap::new();
        for data in data {
            if let Data::Target(hash, is_symbolic) = data {
                wanted.insert(*hash, *is_symbolic);
            }
        }
        let mut wanted: Vec<(Hash, bool)> = wanted.into_iter().collect();
        wanted.sort_by_key(|(hash, _)| self.position(hash));
        let mut cache = SolidCache::default();
        let mut targets = HashMap::new();
        for (index, (hash, is_symbolic)) in wanted.iter().enumerate() {
            ctx.check_cancelled()?;
            let next = wanted.get(index + 1).map(|(hash, _)| hash);
            let mut data = Vec::new();
            // Large data is no target, and there may be too much of it for every link.
            let blob = self.resources.blobs.get(hash);
            if blob.is_some_and(|blob| self.describe(blob).0 > LONGEST_TARGET) {
                targets.insert(*hash, None);
                continue;
            }
            let result = self
                .content(hash, next, &mut cache, ctx)
                .and_then(|mut content| Ok(content.read_to_end(&mut data)?));
            match result {
                Err(e) if e.is_fatal() => return Err(e),
                Err(_) => {}
                Ok(_) => {
                    targets.insert(*hash, target(&data, *is_symbolic));
                }
            }
        }
        Ok(targets)
    }

    /// Something to sort by, so that everything is read in the order of the files.
    fn position(&self, hash: &Hash) -> (usize, u64, u64) {
        match self.resources.blobs.get(hash) {
            None => (0, 0, 0),
            Some(&Blob::Alone(number)) => (1, number as u64, 0),
            Some(&Blob::Solid { group, at, .. }) => (2, group as u64, at),
        }
    }

    /// The verified content of a file. `next` is the file that will be read after it.
    fn content<'a>(
        &'a self,
        hash: &Hash,
        next: Option<&Hash>,
        cache: &'a mut SolidCache,
        ctx: &'a Ctx,
    ) -> Result<Box<dyn Read + 'a>> {
        let blobs = &self.resources.blobs;
        let Some(blob) = blobs.get(hash) else {
            return Err(match &self.missing {
                Some(error) => error.clone(),
                None => Error::corrupt("the content of the file is not in the image"),
            });
        };
        let (data, size): (Box<dyn Read>, u64) = match *blob {
            Blob::Alone(number) => {
                let resource = &self.resources.alone[number];
                (resource.open(ctx)?, resource.size)
            }
            Blob::Solid { group, at, size } => {
                let next = next.and_then(|next| match blobs.get(next) {
                    Some(&Blob::Solid {
                        group: other, at, ..
                    }) if other == group => Some(at),
                    _ => None,
                });
                let end = at.checked_add(size);
                let end = end.ok_or_else(|| Error::corrupt("a file has an impossible size"))?;
                let reader = SolidReader {
                    cache,
                    group: (group, &self.resources.groups[group]),
                    at,
                    end,
                    next,
                    ctx,
                };
                (Box::new(reader), size)
            }
        };
        Ok(Box::new(Hashed {
            data: VerifyingReader::new(data, Some(size), None),
            hasher: Sha1::new(),
            expected: *hash,
        }))
    }

    /// Solid files that begin in the same chunk have the same key.
    fn chunk(&self, index: usize) -> Option<(usize, ChunkId)> {
        let Some(Data::Content(hash)) = self.data.get(index) else {
            return None;
        };
        match self.resources.blobs.get(hash) {
            Some(&Blob::Solid { group, at, .. }) => {
                Some((group, self.resources.groups[group].chunk(at)))
            }
            _ => None,
        }
    }
}

/// Compares the SHA-1 at the end of the data.
struct Hashed<R> {
    data: R,
    hasher: Sha1,
    expected: Hash,
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.data.read(buf)?;
        self.hasher.update(&buf[..len]);
        if len == 0 && !buf.is_empty() {
            let found: Hash = std::mem::take(&mut self.hasher).finalize().into();
            if found != self.expected {
                return Err(Error::checksum("the SHA-1 of the data is wrong").into());
            }
            // Nobody has to ask twice, but it is allowed.
            self.hasher = Sha1::new();
            self.expected = Sha1::digest([]).into();
        }
        Ok(len)
    }
}

impl ArchiveReader for WimReader {
    fn info(&self) -> &ArchiveInfo {
        &self.image.info
    }

    fn entries(&self) -> &[Entry] {
        &self.image.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let image = &*self.image;
        let hash = |index: usize| match (&image.entries[index].meta.kind, &image.data[index]) {
            (EntryKind::File, Data::Content(hash)) => Some(hash),
            _ => None,
        };
        let mut wanted: Vec<usize> = match selection {
            Selection::All => (0..image.entries.len()).collect(),
            Selection::Indices(indices) => {
                let len = image.entries.len();
                indices
                    .iter()
                    .copied()
                    .take_while(|&index| index < len)
                    .collect()
            }
        };
        wanted.sort_by_cached_key(|&index| hash(index).map(|hash| image.position(hash)));
        for (at, &index) in wanted.iter().enumerate() {
            ctx.check_cancelled()?;
            let entry = &image.entries[index];
            let data = match (hash(index), image.data[index]) {
                (Some(hash_of_this), _) => {
                    let next = wanted.get(at + 1).and_then(|&next| hash(next));
                    image.content(hash_of_this, next, &mut self.cache, ctx)
                }
                (None, Data::Encrypted) => Err(Error::unsupported_method(
                    "the file is encrypted by Windows for a certain user",
                )),
                _ => Ok(Box::new(io::empty()) as Box<dyn Read>),
            };
            if deliver(sink, entry, data)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(WimReader {
            image: Arc::clone(&self.image),
            cache: SolidCache::default(),
        }))
    }

    fn block(&self, index: usize) -> usize {
        let image = &self.image;
        let Some((group, chunk)) = image.chunk(index) else {
            return index;
        };
        // The position in the file is different for every chunk, and there are never as many
        // entries as bytes.
        let position = image.resources.groups[group].position(chunk);
        image.entries.len().saturating_add(position as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_parts() {
        let first = first_part(Path::new("a/install3.SWM"), 3).unwrap();
        assert_eq!(first, Path::new("a/install.SWM"));
        assert_eq!(part_path(&first, 1), first);
        assert_eq!(part_path(&first, 12), Path::new("a/install12.SWM"));
        assert_eq!(first_part(Path::new("other.swm"), 2), None);
    }
}
