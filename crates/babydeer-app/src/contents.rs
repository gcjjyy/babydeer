//! An archive as people look at it: folders with sums, kinds of files, search.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use babydeer_core::{
    Archive, CancelToken, Engine, Entry, EntryKind,
    charset::CodePage,
    display::visible,
    format::{Confidence, Input},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::{jobs::read_sums, kinds::Kind, names::file_name, problem::Problem, select::clean_path};

/// How many files of a kind there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct KindShare {
    pub kind: Kind,
    pub files: u64,
    /// 0 for all kinds if the size of a single file is unknown: a comparison would be wrong.
    pub size: u64,
}

/// Counts files by kind.
#[derive(Debug, Clone, Default)]
struct Shares {
    kinds: [(u64, u64); Kind::ALL.len()],
    unknown: bool,
}

impl Shares {
    fn add(&mut self, kind: Kind, size: Option<u64>) {
        let (files, sum) = &mut self.kinds[kind as usize];
        *files += 1;
        *sum = sum.saturating_add(size.unwrap_or(0));
        self.unknown |= size.is_none();
    }

    /// Only those that occur.
    fn list(&self) -> Vec<KindShare> {
        let shares = Kind::ALL.iter().zip(self.kinds);
        shares
            .filter(|(_, (files, _))| *files > 0)
            .map(|(&kind, (files, size))| KindShare {
                kind,
                files,
                size: if self.unknown { 0 } else { size },
            })
            .collect()
    }
}

/// What the desktop app shows about an open archive.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveDetails {
    /// For an archive in another one, the path of the outermost one followed by the
    /// path in there.
    #[serde(with = "crate::paths")]
    pub path: PathBuf,
    /// For showing it, as all names here.
    pub name: String,
    /// Id of the format.
    pub format: String,
    pub format_name: String,
    /// Most frequent first.
    pub methods: Vec<String>,
    pub encrypted: bool,
    pub names_encrypted: bool,
    pub solid: bool,
    #[serde(with = "crate::paths")]
    pub volumes: Vec<PathBuf>,
    pub comment: Option<String>,
    /// Encoding of the names, or `None` if the archive uses Unicode.
    pub encoding: Option<String>,
    pub files: u64,
    pub folders: u64,
    /// `None` if the archive does not record it for every file.
    pub size: Option<u64>,
    /// Size of the archive itself, with all volumes.
    pub packed_size: u64,
    pub kinds: Vec<KindShare>,
    pub can_mount: bool,
    pub can_edit: bool,
    pub can_comment: bool,
    /// Folder to show first: everything in one folder starts inside it.
    pub start_folder: String,
    /// Names of the archives this one is in, outermost first.
    pub inside: Vec<String>,
    pub warnings: Vec<Problem>,
}

/// A folder in a tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderNode {
    pub path: String,
    pub name: String,
    /// There are folders in it.
    pub more: bool,
}

/// A line in the list of files.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// Identifies it in requests.
    pub path: String,
    /// For showing it: what is hidden in the name is written as an escape.
    pub name: String,
    pub folder: bool,
    pub kind: Kind,
    /// For folders the sum of their content. `None` if it is not recorded.
    pub size: Option<u64>,
    pub packed_size: Option<u64>,
    /// Files in a folder, including those in its subfolders.
    pub files: Option<u64>,
    pub modified: Option<Timestamp>,
    pub method: Option<String>,
    /// CRC-32 in hexadecimal.
    pub checksum: Option<String>,
    pub encrypted: bool,
    pub link_target: Option<String>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchRequest {
    /// Matches anywhere in the name; may contain `*` and `?`.
    pub text: String,
    pub kind: Option<Kind>,
    /// Only below this folder.
    pub folder: String,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Inclusive start and exclusive end in milliseconds since the Unix epoch.
    pub modified_from: Option<i64>,
    pub modified_until: Option<i64>,
    pub content: String,
    /// First archive entry to consider (not the number of hits so far).
    pub offset: usize,
}

impl SearchRequest {
    pub(crate) fn matching<'a>(&'a self, entries: &'a [Entry]) -> impl Iterator<Item = &'a Entry> {
        let pattern = NamePattern::new(&self.text);
        let folder = clean_path(&self.folder);
        entries.iter().skip(self.offset).filter(move |entry| {
            let time = entry.meta.modified.map(|stamp| stamp.as_millisecond());
            if entry.is_dir()
                || self
                    .min_size
                    .is_some_and(|min| entry.size.is_none_or(|n| n < min))
                || self
                    .max_size
                    .is_some_and(|max| entry.size.is_none_or(|n| n > max))
                || self
                    .modified_from
                    .is_some_and(|from| time.is_none_or(|t| t < from))
                || self
                    .modified_until
                    .is_some_and(|until| time.is_none_or(|t| t >= until))
            {
                return false;
            }
            let path = clean_path(&entry.path);
            let name = last_part(&path);
            (folder.is_empty()
                || path
                    .strip_prefix(folder.as_ref())
                    .is_some_and(|rest| rest.starts_with('/')))
                && self.kind.is_none_or(|kind| kind == Kind::of(name))
                && pattern.matches(name)
        })
    }
}

/// Rows found by a search.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Found {
    pub rows: Vec<Row>,
    /// There are more.
    pub truncated: bool,
    pub next: Option<usize>,
    /// Files that could not be read as text.
    pub skipped: usize,
}

/// Sums over everything in a folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sum {
    pub files: u64,
    /// Subfolders at any depth.
    pub folders: u64,
    /// `None` if the archive does not record it for every file, as `packed_size`.
    pub size: Option<u64>,
    pub packed_size: Option<u64>,
    /// The latest change of a file.
    pub modified: Option<Timestamp>,
}

impl Sum {
    const NOTHING: Sum = Sum {
        files: 0,
        folders: 0,
        size: Some(0),
        packed_size: Some(0),
        modified: None,
    };

    fn add(&mut self, other: &Sum) {
        self.files += other.files;
        self.folders += other.folders;
        let add = |a: Option<u64>, b: Option<u64>| Some(a?.saturating_add(b?));
        self.size = add(self.size, other.size);
        self.packed_size = add(self.packed_size, other.packed_size);
        self.modified = self.modified.max(other.modified);
    }
}

/// A folder. Names are stored without the path, because hostile archives nest
/// thousands of them.
#[derive(Debug)]
struct Folder {
    parent: usize,
    name: String,
    /// Index of its own entry; many archives contain only files.
    entry: Option<usize>,
    folders: Vec<usize>,
    by_name: HashMap<String, usize>,
    files: Vec<usize>,
    sum: Sum,
}

impl Folder {
    fn new(parent: usize, name: &str) -> Self {
        Folder {
            parent,
            name: name.to_owned(),
            entry: None,
            folders: Vec::new(),
            by_name: HashMap::new(),
            files: Vec::new(),
            sum: Sum::NOTHING,
        }
    }
}

const ROOT: usize = 0;

/// The folders of an archive. Refers to its entries by index, so the methods want
/// the same ones again.
#[derive(Debug)]
pub struct Contents {
    folders: Vec<Folder>,
    shares: Shares,
}

impl Contents {
    pub fn new(entries: &[Entry]) -> Self {
        let mut contents = Contents {
            folders: vec![Folder::new(ROOT, "")],
            shares: Shares::default(),
        };
        // Files of the same folder mostly follow one another.
        let mut last = (String::new(), ROOT);
        for entry in entries {
            let path = clean_path(&entry.path);
            if entry.is_dir() {
                let folder = contents.make_folder(&path);
                contents.folders[folder].entry = Some(entry.index);
                continue;
            }
            let above = path.rsplit_once('/').map_or("", |(above, _)| above);
            if above != last.0 {
                last = (above.to_owned(), contents.make_folder(above));
            }
            // Links and devices have none.
            let size = entry.size.or((!entry.is_file()).then_some(0));
            contents.shares.add(Kind::of(&path), size);
            let folder = &mut contents.folders[last.1];
            folder.files.push(entry.index);
            folder.sum.add(&Sum {
                files: 1,
                folders: 0,
                size,
                packed_size: if entry.is_file() && size != Some(0) {
                    entry.packed_size
                } else {
                    Some(entry.packed_size.unwrap_or(0))
                },
                modified: entry.meta.modified,
            });
        }
        // A folder always comes after the one it is in.
        for i in (1..contents.folders.len()).rev() {
            let mut sum = contents.folders[i].sum;
            sum.folders += 1;
            let parent = contents.folders[i].parent;
            contents.folders[parent].sum.add(&sum);
        }
        contents
    }

    fn make_folder(&mut self, path: &str) -> usize {
        let mut at = ROOT;
        for name in path.split('/').filter(|n| !n.is_empty()) {
            at = match self.folders[at].by_name.get(name) {
                Some(&next) => next,
                None => {
                    let next = self.folders.len();
                    self.folders.push(Folder::new(at, name));
                    self.folders[at].folders.push(next);
                    self.folders[at].by_name.insert(name.to_owned(), next);
                    next
                }
            };
        }
        at
    }

    fn find(&self, path: &str) -> Option<usize> {
        clean_path(path)
            .split('/')
            .filter(|n| !n.is_empty())
            .try_fold(ROOT, |at, name| self.folders[at].by_name.get(name).copied())
    }

    fn path_of(&self, folder: usize) -> String {
        let mut names = Vec::new();
        let mut at = folder;
        while at != ROOT {
            names.push(self.folders[at].name.as_str());
            at = self.folders[at].parent;
        }
        names.reverse();
        names.join("/")
    }

    /// Sums over the whole archive.
    pub fn total(&self) -> Sum {
        self.folders[ROOT].sum
    }

    pub fn kinds(&self) -> Vec<KindShare> {
        self.shares.list()
    }

    /// The first folder with more in it than just another folder.
    pub fn start_folder(&self) -> String {
        let mut at = ROOT;
        while let ([only], true) = (
            self.folders[at].folders.as_slice(),
            self.folders[at].files.is_empty(),
        ) {
            at = *only;
        }
        self.path_of(at)
    }

    /// Folders and files directly in a folder, folders first, otherwise as they
    /// are stored. `None` if there is no such folder.
    pub fn rows(&self, entries: &[Entry], folder: &str) -> Option<Vec<Row>> {
        let at = &self.folders[self.find(folder)?];
        let path = clean_path(folder);
        let mut rows: Vec<Row> = at
            .folders
            .iter()
            .map(|&i| self.folder_row(entries, i, &path))
            .collect();
        // If a name occurs several times, the last one wins when extracting.
        let mut seen: HashSet<String> = at.by_name.keys().cloned().collect();
        let files = at.files.iter().rev().filter_map(|&i| entries.get(i));
        let mut files: Vec<Row> = files
            .map(file_row)
            .filter(|row| seen.insert(last_part(&row.path).to_owned()))
            .collect();
        files.reverse();
        rows.append(&mut files);
        Some(rows)
    }

    /// The folders directly in a folder, by name. None if there is no such folder.
    pub fn folders(&self, folder: &str) -> Vec<FolderNode> {
        let Some(at) = self.find(folder) else {
            return Vec::new();
        };
        let above = clean_path(folder);
        let folders = self.folders[at].folders.iter();
        let folders = folders.map(|&i| &self.folders[i]);
        let mut nodes: Vec<FolderNode> = folders
            .map(|folder| FolderNode {
                path: join(&above, &folder.name),
                name: visible(&folder.name).into_owned(),
                more: !folder.folders.is_empty(),
            })
            .collect();
        nodes.sort_by_cached_key(|node| node.name.to_lowercase());
        nodes
    }

    fn folder_row(&self, entries: &[Entry], index: usize, parent: &str) -> Row {
        let folder = &self.folders[index];
        let entry = folder.entry.and_then(|i| entries.get(i));
        Row {
            path: join(parent, &folder.name),
            name: visible(&folder.name).into_owned(),
            folder: true,
            kind: Kind::Other,
            size: folder.sum.size,
            packed_size: folder.sum.packed_size,
            files: Some(folder.sum.files),
            modified: folder
                .sum
                .modified
                .or_else(|| entry.and_then(|e| e.meta.modified)),
            method: None,
            checksum: None,
            encrypted: false,
            link_target: None,
            comment: entry.and_then(|e| e.meta.comment.clone()),
        }
    }

    /// A file by its path. If there are several of the same name, the last one counts.
    pub fn file<'a>(&self, entries: &'a [Entry], path: &str) -> Option<&'a Entry> {
        let path = clean_path(path);
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let files = &self.folders[self.find(folder)?].files;
        let mut files = files.iter().rev().filter_map(|&i| entries.get(i));
        files.find(|entry| clean_path(&entry.path) == path)
    }

    /// Find files by name and kind.
    pub fn search(&self, entries: &[Entry], request: &SearchRequest, limit: usize) -> Found {
        let mut found = Found::default();
        for entry in request.matching(entries) {
            if found.rows.len() == limit {
                found.truncated = true;
                found.next = Some(entry.index);
                break;
            }
            found.rows.push(file_row(entry));
        }
        found
    }

    /// Everything the desktop app wants to know about an archive.
    pub fn describe(
        &self,
        archive: &Archive,
        path: PathBuf,
        inside: Vec<String>,
        warnings: Vec<Problem>,
    ) -> ArchiveDetails {
        let info = archive.info();
        let format = archive.format();
        let total = self.total();
        let can_edit = format.write.is_some_and(|w| w.edit)
            && info.volumes.len() <= 1
            && info.sfx_offset == 0
            && inside.is_empty()
            && !info.damaged
            && !info.trailing_data;
        ArchiveDetails {
            can_mount: inside.is_empty()
                && info.volumes.len() <= 1
                && !info.damaged
                && info.sfx_offset == 0
                && format.mime_types.contains(&"application/x-iso9660-image")
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("iso")),
            name: visible(&file_name(&path)).into_owned(),
            path,
            format: format.id.to_owned(),
            format_name: info.variant.unwrap_or_else(|| format.name.to_owned()),
            methods: methods(archive.entries()),
            encrypted: info.encrypted || info.names_encrypted,
            names_encrypted: info.names_encrypted,
            solid: info.solid,
            volumes: info.volumes,
            comment: info.comment,
            encoding: info.name_encoding,
            files: total.files,
            folders: total.folders,
            size: total.size,
            packed_size: archive.packed_size(),
            kinds: self.kinds(),
            can_edit,
            can_comment: can_edit && format.write.is_some_and(|w| w.comment),
            start_folder: self.start_folder(),
            inside,
            warnings,
        }
    }
}

fn last_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

pub(crate) fn file_row(entry: &Entry) -> Row {
    let path = clean_path(&entry.path).into_owned();
    Row {
        name: visible(last_part(&path)).into_owned(),
        folder: false,
        kind: Kind::of(&path),
        path,
        size: entry.size,
        packed_size: entry.packed_size,
        files: None,
        modified: entry.meta.modified,
        method: entry.method.clone(),
        checksum: entry.crc32.map(|crc| format!("{crc:08x}")),
        encrypted: entry.encrypted,
        link_target: match &entry.meta.kind {
            EntryKind::Symlink { target }
            | EntryKind::Hardlink { target }
            | EntryKind::Copy { target } => Some(visible(target).into_owned()),
            _ => None,
        },
        comment: entry.meta.comment.clone(),
    }
}

/// The compression methods in use, most frequent first.
pub fn methods(entries: &[Entry]) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for method in entries.iter().filter_map(|e| e.method.as_deref()) {
        *counts.entry(method).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    counts.into_iter().map(|(m, _)| m.to_owned()).collect()
}

/// Matches anywhere in a name, or the whole name if there are wildcards.
struct NamePattern {
    text: String,
    wildcards: Option<regex::Regex>,
}

impl NamePattern {
    fn new(text: &str) -> Self {
        let text: String = text.trim().nfc().collect();
        let wildcards = text.contains(['*', '?']).then(|| {
            let pattern = regex::escape(&text)
                .replace(r"\*", ".*")
                .replace(r"\?", ".");
            regex::Regex::new(&format!("(?is)^{pattern}$")).ok()
        });
        NamePattern {
            wildcards: wildcards.flatten(),
            text: text.to_lowercase(),
        }
    }

    fn matches(&self, name: &str) -> bool {
        match &self.wildcards {
            Some(regex) => regex.is_match(name),
            None => name.to_lowercase().contains(&self.text),
        }
    }
}

/// Names as they look in another encoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EncodingSample {
    pub encoding: String,
    pub names: Vec<String>,
}

/// Show some names in every encoding in which all of them make sense, so that a
/// person can recognise the right one.
pub fn preview_encodings(entries: &[Entry], names: usize) -> Vec<EncodingSample> {
    let raw: Vec<&[u8]> = entries
        .iter()
        .filter_map(|e| e.raw_path.as_deref())
        .filter(|raw| !raw.is_ascii())
        .collect();
    CodePage::selectable()
        .iter()
        .filter_map(|label| Some((label, CodePage::for_label(label)?)))
        .filter(|(_, page)| raw.iter().all(|name| page.decode_strict(name).is_some()))
        .map(|(label, page)| {
            let mut seen = HashSet::new();
            let last_part = |raw: &&[u8]| {
                let path = page.decode(raw);
                let path = path.trim_end_matches(['/', '\\']);
                visible(path.rsplit(['/', '\\']).next().unwrap_or(path)).into_owned()
            };
            EncodingSample {
                encoding: (*label).to_owned(),
                names: raw
                    .iter()
                    .map(last_part)
                    .filter(|name| !name.is_ascii() && seen.insert(name.clone()))
                    .take(names)
                    .collect(),
            }
        })
        .collect()
}

/// Files and folders somebody wants to put into an archive, or to open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PathInfo {
    #[serde(with = "crate::paths")]
    pub path: PathBuf,
    /// For showing it.
    pub name: String,
    pub folder: bool,
    pub size: u64,
    pub files: u64,
    pub kinds: Vec<KindShare>,
    /// Baby Deer can open it.
    pub archive: bool,
    /// It is a list of checksums, such as `SHA256SUMS`.
    pub checksums: bool,
}

/// Describe files and folders. Folders are counted, which may take a while.
pub fn inspect(engine: &Engine, paths: &[PathBuf], cancel: &CancelToken) -> Vec<PathInfo> {
    // Looking into thousands of files takes longer than anybody wants to wait.
    let look_inside = paths.len() <= 100;
    paths
        .iter()
        .map(|path| {
            let mut shares = Shares::default();
            let folder = path.is_dir();
            for file in walkdir::WalkDir::new(path)
                .into_iter()
                .take_while(|_| cancel.may_proceed())
                .filter_map(|e| e.ok())
                .filter(|e| !e.file_type().is_dir())
            {
                let size = file.metadata().map_or(0, |m| m.len());
                shares.add(Kind::of(&file.file_name().to_string_lossy()), Some(size));
            }
            let kinds = shares.list();
            PathInfo {
                name: visible(&file_name(path)).into_owned(),
                folder,
                size: kinds.iter().map(|k| k.size).sum(),
                files: kinds.iter().map(|k| k.files).sum(),
                kinds,
                archive: !folder && is_archive(engine, path, look_inside),
                checksums: !folder && read_sums(path, None).is_ok(),
                path: path.clone(),
            }
        })
        .collect()
}

/// Whether people would call a file an archive. Many documents are ZIP archives as well, but
/// whoever has written a letter does not want to see how it is stored.
pub(crate) fn is_archive(engine: &Engine, path: &Path, look_inside: bool) -> bool {
    Kind::of(&file_name(path)) != Kind::Document && can_open(engine, path, look_inside)
}

/// Whether Baby Deer can open a file. Without a look inside, its name has to do.
pub(crate) fn can_open(engine: &Engine, path: &Path, look_inside: bool) -> bool {
    let name = file_name(path);
    if engine.format_by_name(&name).is_some()
        || path
            .extension()
            .is_some_and(|ext| ext == crate::kinds::FIRST_VOLUME_EXTENSION)
    {
        return true;
    }
    if !look_inside {
        return false;
    }
    let found = Input::from_path(path).and_then(|input| engine.identify(&input));
    found.is_ok_and(|found| {
        found
            .first()
            .is_some_and(|c| c.confidence >= Confidence::STRONG)
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::Arc};

    use babydeer_core::{Ctx, format::OpenOptions, testing::TestBox};

    use super::*;

    fn archive(entries: &[(&str, &[u8])]) -> Archive {
        let entries: Vec<_> = entries
            .iter()
            .map(|(name, data)| match name.strip_suffix('/') {
                Some(folder) => (folder, EntryKind::Directory, *data),
                None => (*name, EntryKind::File, *data),
            })
            .collect();
        let input = Input::from_source(Arc::new(TestBox::build(&entries)), "a.tbox");
        TestBox::engine()
            .open_input(input, &OpenOptions::default(), &Ctx::default())
            .unwrap()
    }

    fn brief(rows: &[Row]) -> Vec<(&str, u64, u64)> {
        rows.iter()
            .map(|r| (r.path.as_str(), r.size.unwrap(), r.files.unwrap_or(0)))
            .collect()
    }

    #[test]
    fn an_unknown_size_is_not_nothing() {
        let archive = archive(&[
            ("bin/tool.exe", b"12345"),
            ("bin/icon.png", b"123"),
            ("read.me", b"1"),
        ]);
        let mut entries = archive.entries().to_vec();
        entries[1].size = None;
        let contents = Contents::new(&entries);
        assert_eq!(contents.total().size, None);
        let rows = contents.rows(&entries, "").unwrap();
        let sizes: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.size)).collect();
        assert_eq!(sizes, [("bin", None), ("read.me", Some(1))]);
        // The strip then goes by the number of files.
        let kinds = contents.kinds();
        assert!(kinds.len() > 1 && kinds.iter().all(|k| k.size == 0 && k.files == 1));
    }

    #[test]
    fn folders_have_sums_even_without_entries_of_their_own() {
        let archive = archive(&[
            ("trip/seoul/1.jpg", b"12345"),
            ("trip/seoul/2.JPG", b"123"),
            ("./trip/notes.txt", b"1"),
            ("trip/empty/", b""),
            ("trip/notes.txt", b"22"),
        ]);
        let contents = Contents::new(archive.entries());
        assert_eq!(contents.start_folder(), "trip");
        let root = contents.rows(archive.entries(), "").unwrap();
        assert_eq!(brief(&root), [("trip", 11, 4)]);
        assert_eq!(
            root[0].modified.unwrap().to_string(),
            "2020-01-02T03:04:05Z"
        );
        assert_eq!(
            brief(&contents.rows(archive.entries(), "trip/").unwrap()),
            [
                ("trip/seoul", 8, 2),
                ("trip/empty", 0, 0),
                ("trip/notes.txt", 2, 0),
            ],
            "the later one of two files with the same name counts"
        );
        let tree: Vec<_> = contents.folders("trip").into_iter().collect();
        let tree: Vec<_> = tree.iter().map(|f| (f.path.as_str(), f.more)).collect();
        assert_eq!(tree, [("trip/empty", false), ("trip/seoul", false)]);
        assert!(contents.folders("")[0].more);
        assert!(contents.folders("trip/busan").is_empty());
        assert_eq!(contents.rows(archive.entries(), "trip/busan"), None);
        assert_eq!(contents.rows(archive.entries(), "trip/notes.txt"), None);

        let details = contents.describe(&archive, "a.tbox".into(), Vec::new(), Vec::new());
        assert_eq!(
            (details.files, details.folders, details.size),
            (4, 3, Some(11))
        );
        let kinds: Vec<_> = details.kinds.iter().map(|k| (k.kind, k.files)).collect();
        assert_eq!(kinds, [(Kind::Document, 2), (Kind::Image, 2)]);
    }

    #[test]
    fn searching_by_name_kind_and_folder() {
        let archive = archive(&[
            ("a/Holiday.jpg", b"1"),
            ("a/holiday.txt", b"1"),
            ("ab/my holiday.png", b"1"),
            ("holiday/x.jpg", b"1"),
        ]);
        let contents = Contents::new(archive.entries());
        let search = |text: &str, kind: Option<Kind>, folder: &str| {
            let request = SearchRequest {
                text: text.into(),
                kind,
                folder: folder.into(),
                ..SearchRequest::default()
            };
            let found = contents.search(archive.entries(), &request, 100);
            found.rows.into_iter().map(|r| r.path).collect::<Vec<_>>()
        };
        assert_eq!(search("HOLI", None, "").len(), 3);
        assert_eq!(search("holi*.jpg", None, ""), ["a/Holiday.jpg"]);
        assert_eq!(
            search("holiday", None, "a"),
            ["a/Holiday.jpg", "a/holiday.txt"]
        );
        assert_eq!(search("", Some(Kind::Image), "").len(), 3);
        assert_eq!(
            search("holiday", Some(Kind::Image), "ab"),
            ["ab/my holiday.png"]
        );
        let everything = SearchRequest::default();
        let found = contents.search(archive.entries(), &everything, 2);
        assert_eq!((found.rows.len(), found.truncated), (2, true));
    }

    #[test]
    fn searching_by_time_excludes_unknown_dates_and_uses_half_open_days() {
        let archive = archive(&[("unknown", b""), ("start", b""), ("end", b"")]);
        let mut entries = archive.entries().to_vec();
        for (entry, time) in entries.iter_mut().zip([None, Some(1000), Some(2000)]) {
            entry.meta.modified = time.map(|t| Timestamp::from_millisecond(t).unwrap());
        }
        let search = SearchRequest {
            modified_from: Some(1000),
            modified_until: Some(2000),
            ..SearchRequest::default()
        };
        assert_eq!(
            search
                .matching(&entries)
                .map(Entry::name)
                .collect::<Vec<_>>(),
            ["start"]
        );
    }

    #[test]
    fn hidden_characters_are_shown_and_kept() {
        let archive = archive(&[("gpj\u{202e}/fdp\u{202e}exe.pdf", b"1")]);
        let contents = Contents::new(archive.entries());
        let rows = contents.rows(archive.entries(), "gpj\u{202e}").unwrap();
        assert_eq!(rows[0].path, "gpj\u{202e}/fdp\u{202e}exe.pdf");
        assert_eq!(rows[0].name, r"fdp\u{202e}exe.pdf");
        assert_eq!(contents.folders("")[0].name, r"gpj\u{202e}");
    }

    #[test]
    fn deep_nesting_costs_no_more_than_the_names() {
        let deep = "a/".repeat(20_000) + "x";
        let archive = archive(&[(deep.as_str(), b"1")]);
        let contents = Contents::new(archive.entries());
        assert_eq!(contents.total().folders, 20_000);
        assert_eq!(contents.start_folder().len(), 39_999);
    }

    #[test]
    fn dropped_files_are_described() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("folder")).unwrap();
        fs::write(dir.path().join("folder/a.txt"), "123").unwrap();
        fs::write(dir.path().join("folder/b.mp3"), "4567").unwrap();
        fs::write(dir.path().join("renamed.dat"), TestBox::build(&[])).unwrap();
        fs::write(dir.path().join("text.txt"), "x").unwrap();
        fs::write(dir.path().join("MD5SUMS"), "0".repeat(32) + "  text.txt").unwrap();
        let paths = ["folder", "renamed.dat", "text.txt", "MD5SUMS"].map(|n| dir.path().join(n));
        let info = inspect(&TestBox::engine(), &paths, &CancelToken::new());
        assert_eq!((info[0].files, info[0].size, info[0].folder), (2, 7, true));
        assert_eq!(info[0].kinds.len(), 2);
        assert_eq!(
            info.iter()
                .map(|i| (i.archive, i.checksums))
                .collect::<Vec<_>>(),
            [(false, false), (true, false), (false, false), (false, true)]
        );
    }
}
