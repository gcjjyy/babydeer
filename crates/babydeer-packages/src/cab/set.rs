//! Cabinets that belong together.

use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Ctx, Error, ErrorCode, Result,
    charset::NameDecoder,
    format::{Input, OpenOptions},
    source::{ConcatSource, FileSource, SharedSource},
};

use super::header::{Cabinet, FileRecord};

/// Where another cabinet of the set is.
pub(crate) enum Found {
    File(PathBuf),
    /// Inside of another file.
    Stream(SharedSource),
}

/// The data of a folder in one of the cabinets.
#[derive(Debug, Clone, Copy)]
pub(super) struct Part {
    /// Where the first record is.
    pub at: u64,
    pub records: u16,
    /// Bytes in front of the data of every record.
    pub reserve: u8,
}

/// Files that are compressed together.
#[derive(Debug, Clone)]
pub(super) struct Folder {
    pub method: u16,
    pub parts: Vec<Part>,
    /// Why the folder has no beginning.
    pub no_start: Option<Error>,
    /// Why the folder has no end.
    pub no_end: Option<Error>,
}

/// A file of the set.
#[derive(Debug, Clone)]
pub(crate) struct File {
    pub folder: usize,
    pub offset: u64,
    pub size: u64,
    pub date: u16,
    pub time: u16,
    pub attributes: u16,
    pub name: Vec<u8>,
}

/// One or several cabinets with everything in them.
#[derive(Debug, Clone)]
pub(crate) struct Set {
    /// All cabinets, one after the other.
    pub(super) source: All,
    pub(super) folders: Vec<Folder>,
    pub files: Vec<File>,
    /// The files of the cabinets, in their order. `None` for those that are streams.
    pub paths: Vec<Option<PathBuf>>,
    /// The first cabinet that could not be found.
    pub missing: Option<Error>,
    pub damaged: bool,
}

/// The data of all cabinets.
#[derive(Clone)]
pub(super) struct All(pub SharedSource);

impl std::fmt::Debug for All {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.0.size())
    }
}

/// A cabinet and where it is.
struct Member {
    cabinet: Cabinet,
    place: Found,
}

impl Set {
    /// Open the cabinet in `source` and all others it belongs to, which `find` gets for their
    /// names. `known` files are in the archive already.
    pub fn open(
        source: SharedSource,
        lenient: bool,
        known: usize,
        ctx: &Ctx,
        find: &mut dyn FnMut(&[u8]) -> Result<Option<Found>>,
    ) -> Result<Self> {
        let first = Cabinet::read(&source, lenient, known, ctx)?;
        let (set, start) = (first.set, first.number);
        let mut known = known + first.files.len();
        let mut asked: HashSet<Vec<u8>> = HashSet::new();
        let mut names: Vec<Vec<u8>> = [&first.next, &first.previous]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let place = Found::Stream(source);
        let mut members = BTreeMap::from([(
            start,
            Member {
                cabinet: first,
                place,
            },
        )]);
        while let Some(name) = names.pop() {
            ctx.check_cancelled()?;
            if !asked.insert(name.clone()) {
                continue;
            }
            let Some(place) = find(&name)? else { continue };
            let source: SharedSource = match &place {
                Found::File(path) => FileSource::shared(path)?,
                Found::Stream(source) => Arc::clone(source),
            };
            let cabinet = match Cabinet::read(&source, lenient, known, ctx) {
                Ok(cabinet) => cabinet,
                // It is as good as missing, but the others are not worse for it.
                Err(e) if !e.is_fatal() && e.code() != ErrorCode::LimitExceeded => continue,
                Err(e) => return Err(e),
            };
            if cabinet.set != set || members.contains_key(&cabinet.number) {
                continue;
            }
            known += cabinet.files.len();
            names.extend(
                [&cabinet.next, &cabinet.previous]
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            members.insert(cabinet.number, Member { cabinet, place });
        }
        Self::join(members)
    }

    /// Open a cabinet and those next to it in the same directory.
    pub fn from_input(input: &Input, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let mut neighbours = input.path.as_deref().map(Neighbours::new);
        let locale = options.locale.as_deref();
        let mut find = |name: &[u8]| {
            let name = NameDecoder::new([name], options.encoding, locale).decode(name);
            let found = neighbours.as_mut().and_then(|n| n.find(&name));
            Ok(found.map(Found::File))
        };
        let source = Arc::clone(&input.source);
        let mut set = Self::open(source, options.lenient, 0, ctx, &mut find)?;
        for path in &mut set.paths {
            if path.is_none() {
                path.clone_from(&input.path);
            }
        }
        Ok(set)
    }

    pub fn folder_count(&self) -> usize {
        self.folders.len()
    }

    fn join(members: BTreeMap<u16, Member>) -> Result<Self> {
        // Cabinets that are files stay closed until they are needed.
        let mut sources = Vec::new();
        let mut files = Vec::new();
        for member in members.values() {
            match &member.place {
                Found::Stream(source) => sources.push(Arc::clone(source)),
                Found::File(path) => files.push(path.clone()),
            }
        }
        let files_at: u64 = sources.iter().map(|source| source.size()).sum();
        let files = ConcatSource::from_files(&files)?;
        let mut starts = (0..).map_while(|index| files.part_start(index));
        let starts: Vec<u64> = starts.by_ref().map(|start| files_at + start).collect();
        let mut file_starts = starts.into_iter();
        let mut stream_start = 0;
        sources.push(Arc::new(files));

        let mut set = Set {
            source: All(Arc::new(ConcatSource::new(sources))),
            folders: Vec::new(),
            files: Vec::new(),
            paths: Vec::new(),
            missing: None,
            damaged: false,
        };
        let mut before: Option<(u16, bool, Option<Vec<u8>>)> = None;
        let count = members.len();
        for (position, (number, member)) in members.into_iter().enumerate() {
            let at = match member.place {
                Found::Stream(source) => {
                    set.paths.push(None);
                    stream_start += source.size();
                    stream_start - source.size()
                }
                Found::File(path) => {
                    set.paths.push(Some(path));
                    file_starts.next().unwrap_or_default()
                }
            };
            let cabinet = member.cabinet;
            set.damaged |= cabinet.damaged;
            let follows = match &before {
                Some((last, ..)) => *last + 1 == number,
                // Many programs number cabinets that do not belong to a set as they like.
                None => number == 0 || cabinet.previous.is_none(),
            };
            if !follows {
                let names = before.as_ref().and_then(|(.., next)| next.as_ref());
                let error = missing(names.or(cabinet.previous.as_ref()));
                set.missing.get_or_insert(error);
            }
            let joins = follows
                && cabinet.is_continued()
                && before.as_ref().is_some_and(|(_, continues, _)| *continues);
            set.add(&cabinet, at, joins);
            if position + 1 == count && cabinet.next.is_some() {
                set.missing.get_or_insert(missing(cabinet.next.as_ref()));
            }
            before = Some((number, cabinet.continues(), cabinet.next));
        }
        Ok(set)
    }

    /// Add the content of a cabinet that begins at `start`. If it `joins` the one before, its
    /// first folder is the rest of the last one there.
    fn add(&mut self, cabinet: &Cabinet, start: u64, joins: bool) {
        let first = match joins {
            true => self.folders.len().saturating_sub(1),
            false => self.folders.len(),
        };
        let is_continued = cabinet.is_continued();
        for (index, record) in cabinet.folders.iter().enumerate() {
            let part = Part {
                at: start + u64::from(record.at),
                records: record.records,
                reserve: cabinet.reserve,
            };
            if index == 0
                && joins
                && let Some(folder) = self.folders.last_mut()
            {
                match folder.method == record.method {
                    true => folder.no_end = None,
                    false => folder.no_end = Some(Error::corrupt("the cabinets do not fit")),
                }
                folder.parts.push(part);
                continue;
            }
            let is_cut = index == 0 && is_continued;
            self.folders.push(Folder {
                method: record.method,
                parts: vec![part],
                no_start: is_cut.then(|| missing(cabinet.previous.as_ref())),
                no_end: None,
            });
        }
        if cabinet.continues()
            && let Some(folder) = self.folders.last_mut()
        {
            folder.no_end = Some(missing(cabinet.next.as_ref()));
        }

        // What continues here is listed in the cabinet before as well.
        let mut known = HashSet::new();
        if joins {
            let earlier = self.files.iter().filter(|file| file.folder == first);
            known.extend(earlier.map(|file| (file.offset, file.name.clone())));
        }
        for file in &cabinet.files {
            let FileRecord { place, offset, .. } = *file;
            let is_known = place.folder == 0 && known.contains(&(offset.into(), file.name.clone()));
            if is_known {
                continue;
            }
            self.files.push(File {
                folder: first + place.folder,
                offset: offset.into(),
                size: file.size.into(),
                date: file.date,
                time: file.time,
                attributes: file.attributes,
                name: file.name.clone(),
            });
        }
    }
}

fn missing(name: Option<&Vec<u8>>) -> Error {
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        return Error::new(ErrorCode::MissingVolume, "a cabinet of the set is missing");
    };
    let name = String::from_utf8_lossy(name).into_owned();
    let error = Error::new(
        ErrorCode::MissingVolume,
        format!("the cabinet {name} is missing"),
    );
    error.with_path(name)
}

/// Finds files next to another one. The names in cabinets are often written in other cases
/// than those of the files.
pub(crate) struct Neighbours {
    folder: PathBuf,
    /// All files, once they are needed.
    names: Option<Vec<(String, OsString)>>,
}

impl Neighbours {
    pub fn new(path: &Path) -> Self {
        let folder = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        Neighbours {
            folder: folder.to_owned(),
            names: None,
        }
    }

    /// Archives must not lead anywhere else, so only the last part of `name` counts.
    pub fn find(&mut self, name: &str) -> Option<PathBuf> {
        let name = name.rsplit(['/', '\\']).next()?;
        if matches!(name, "" | "." | "..") {
            return None;
        }
        let exact = self.folder.join(name);
        if exact.is_file() {
            return Some(exact);
        }
        let folder = &self.folder;
        let names = self.names.get_or_insert_with(|| {
            let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
            let names = files.map(|file| file.file_name());
            names
                .map(|name| (name.to_string_lossy().to_lowercase(), name))
                .collect()
        });
        let wanted = name.to_lowercase();
        let (_, found) = names.iter().find(|(name, _)| *name == wanted)?;
        Some(folder.join(found)).filter(|path| path.is_file())
    }
}
