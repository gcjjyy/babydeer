//! Gathering files from disk for a new archive.
//!
//! The input `dir/photos` becomes the entry `photos`, and what is in there becomes
//! `photos/...`. Some names cannot be taken over as they are: decomposed ones, ones
//! that are not Unicode, and ones that belong to another file already. The content
//! of a renamed folder has to follow it, so names are built on the way down.

mod names;

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    ffi::{OsStr, OsString},
    fs::{self, File},
    path::{Component, Path, PathBuf},
};

use serde::Serialize;
use walkdir::{DirEntry, WalkDir};

use self::{
    names::{Names, Text, join, last_component},
    system::FileId,
};
use crate::{
    charset::{CodePage, NameDecoder, NameEncoding},
    ctx::Ctx,
    engine::Patterns,
    entry::{EntryKind, Metadata},
    error::{Error, ErrorCode, Result, ResultExt},
    extract::is_junk,
    fsutil::is_temp_name,
    time::{Timestamp, from_system_time},
    writer::{EntryData, NewEntry},
};

#[derive(Debug, Clone)]
pub struct CollectOptions {
    /// Leave out everything matching one of these patterns.
    pub exclude: Vec<String>,
    /// If not empty, only take files matching one of these patterns.
    pub include: Vec<String>,
    pub skip_junk: bool,
    /// Archive the target of symlinks instead of the links themselves. The engine
    /// always does so if the format has no links.
    pub follow_symlinks: bool,
    /// Store a file with several names once and its other names as links, where the
    /// system tells which these are. The engine never does so if the format has no
    /// such links.
    pub hard_links: bool,
    pub empty_folders: bool,
    /// Folder inside the archive to put everything into.
    pub prefix: Option<String>,
    /// Name entries relative to this folder instead of each input's parent. Inputs
    /// outside of it are named as if there was no base.
    pub base: Option<PathBuf>,
    /// Store names in composed form (NFC). macOS hands out decomposed names,
    /// which look broken on other systems, notoriously so for Korean.
    pub normalize_names: bool,
    /// The user's locale, such as `ko-KR`. It helps to read names that are not
    /// Unicode, which old archives and disks leave behind on Linux.
    pub locale: Option<String>,
}

impl Default for CollectOptions {
    fn default() -> Self {
        CollectOptions {
            exclude: Vec::new(),
            include: Vec::new(),
            skip_junk: true,
            follow_symlinks: false,
            hard_links: true,
            empty_folders: true,
            prefix: None,
            base: None,
            normalize_names: true,
            locale: None,
        }
    }
}

/// A file system object that will become an entry.
#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub source: PathBuf,
    /// Name inside the archive.
    pub path: String,
    #[serde(flatten)]
    pub meta: Metadata,
    pub size: u64,
}

impl Item {
    /// Store a further name of a file as a file of its own.
    pub(crate) fn separate(&mut self) {
        if let EntryKind::Hardlink { .. } = self.meta.kind {
            self.meta.kind = EntryKind::File;
            self.size = fs::metadata(&self.source).map_or(0, |meta| meta.len());
        }
    }

    /// Open the item for writing to an archive.
    pub fn open(&self) -> Result<NewEntry<'static>> {
        let data = if self.meta.kind.is_file() {
            EntryData::File {
                file: File::open(&self.source).at_path(&self.source)?,
                path: self.source.clone(),
            }
        } else {
            EntryData::Empty
        };
        Ok(NewEntry {
            path: self.path.clone(),
            meta: self.meta.clone(),
            data,
        })
    }
}

/// Files that could not be read while collecting.
#[derive(Debug, Clone, Serialize)]
pub struct Unreadable {
    pub path: PathBuf,
    pub code: ErrorCode,
    pub message: String,
}

impl Unreadable {
    pub(crate) fn new(path: &Path, error: &Error) -> Self {
        Unreadable {
            path: path.to_path_buf(),
            code: error.code(),
            message: error.message().to_owned(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Collected {
    /// Sorted so that the result does not depend on the file system's order.
    pub items: Vec<Item>,
    pub total_bytes: u64,
    pub unreadable: Vec<Unreadable>,
}

impl Collected {
    pub fn folders(&self) -> u64 {
        let folders = self.items.iter().filter(|i| i.meta.kind.is_dir());
        folders.count() as u64
    }
}

/// Collect the given files and folders recursively.
///
/// `skip` lists files that must not be included, most importantly the archive
/// being written.
pub fn collect(
    inputs: &[PathBuf],
    options: &CollectOptions,
    skip: &[PathBuf],
    ctx: &Ctx,
) -> Result<Collected> {
    collect_beside(inputs, options, skip, &|_| false, ctx)
}

/// The same for files that join others. If two files have the same name, the new
/// name for the second one is not among those that are taken already.
pub(crate) fn collect_beside(
    inputs: &[PathBuf],
    options: &CollectOptions,
    skip: &[PathBuf],
    is_taken: &dyn Fn(&str) -> bool,
    ctx: &Ctx,
) -> Result<Collected> {
    let mut collector = Collector::new(options, skip, is_taken, None, ctx)?;
    collector.add_all(inputs)?;
    if !collector.text.unknown.is_empty() {
        // Which encoding it is can only be told from all names together.
        let names = collector.text.unknown.iter().map(Vec::as_slice);
        let decoder = NameDecoder::new(names, NameEncoding::Auto, options.locale.as_deref());
        let code_page = Some(decoder.code_page());
        collector = Collector::new(options, skip, is_taken, code_page, ctx)?;
        collector.add_all(inputs)?;
    }
    Ok(collector.finish())
}

/// A folder that leads to the current item.
struct Folder {
    /// Name in the archive; empty at the top.
    name: String,
    /// How many links have been followed to get there.
    links: usize,
}

struct Collector<'a> {
    options: &'a CollectOptions,
    exclude: Patterns,
    include: Option<Patterns>,
    prefix: String,
    /// Real paths of the files that must not be included, and their names.
    skip: HashSet<PathBuf>,
    skip_names: HashSet<OsString>,
    text: Text,
    names: Names<'a>,
    system: system::Describer,
    /// How often folders have been entered through a link behind another link.
    detours: HashMap<PathBuf, u32>,
    /// The entry of each file that has other names as well.
    first_names: HashMap<FileId, String>,
    out: Collected,
    warnings: Vec<(&'static str, String, String)>,
    ctx: &'a Ctx,
}

impl<'a> Collector<'a> {
    fn new(
        options: &'a CollectOptions,
        skip: &[PathBuf],
        is_taken: &'a dyn Fn(&str) -> bool,
        code_page: Option<CodePage>,
        ctx: &'a Ctx,
    ) -> Result<Self> {
        let include = (!options.include.is_empty())
            .then(|| Patterns::new(&options.include))
            .transpose()?;
        let skip: HashSet<PathBuf> = skip.iter().filter_map(|p| real_path(p)).collect();
        let mut text = Text {
            compose: options.normalize_names,
            code_page,
            unknown: Vec::new(),
        };
        let prefix = options.prefix.as_deref().unwrap_or_default();
        Ok(Collector {
            options,
            exclude: Patterns::new(&options.exclude)?,
            include,
            prefix: text.entry_path(Path::new(prefix))?,
            skip_names: skip
                .iter()
                .filter_map(|p| p.file_name())
                .map(OsStr::to_owned)
                .collect(),
            skip,
            text,
            names: Names::new(is_taken),
            system: system::Describer::default(),
            detours: HashMap::new(),
            first_names: HashMap::new(),
            out: Collected::default(),
            warnings: Vec::new(),
            ctx,
        })
    }

    fn add_all(&mut self, inputs: &[PathBuf]) -> Result<()> {
        let follow = self.options.follow_symlinks;
        for input in inputs {
            // Fail right away for typos; problems deeper down are only reported.
            fs::symlink_metadata(input).at_path(input)?;
            let root = self.root_name(input)?;
            let root = join(&self.prefix, &root);
            let mut parents: Vec<Folder> = Vec::new();
            let mut walk = WalkDir::new(input)
                .follow_links(follow)
                .follow_root_links(follow)
                .sort_by_file_name()
                .into_iter();
            while let Some(item) = walk.next() {
                self.ctx.check_cancelled()?;
                let item = match item {
                    Ok(item) => item,
                    Err(e) => {
                        let path = e.path().unwrap_or(input).to_path_buf();
                        let error = e.into_io_error().map_or_else(
                            || Error::invalid_argument("a symbolic link points to its own parent"),
                            Error::from,
                        );
                        self.leave_out(&path, &error);
                        continue;
                    }
                };
                parents.truncate(item.depth());
                let (name, links) = match parents.last() {
                    Some(folder) => {
                        let name = self.text.convert(item.file_name());
                        (join(&folder.name, &name), folder.links)
                    }
                    None => (root.clone(), 0),
                };
                let links = links + usize::from(follow && item.path_is_symlink());
                let is_dir = item.file_type().is_dir();
                match self.add(&item, name, links)? {
                    Some(name) if is_dir => parents.push(Folder { name, links }),
                    None if is_dir => walk.skip_current_dir(),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Returns the final name, or `None` if the item is not wanted.
    fn add(&mut self, item: &DirEntry, name: String, links: usize) -> Result<Option<String>> {
        if name.is_empty() {
            // The content of "." goes to the top of the archive.
            return Ok(Some(name));
        }
        let path = item.path();
        let is_root = item.depth() == 0;
        // An input was chosen by the user, so never call it junk.
        let is_junk = !is_root && self.options.skip_junk && is_junk(last_component(&name));
        if is_junk || self.exclude.matches(&name) || self.is_output(item) {
            return Ok(None);
        }
        if let Some(include) = &self.include
            && !item.file_type().is_dir()
            && !include.matches(&name)
        {
            return Ok(None);
        }
        if links > 1 && item.file_type().is_dir() && self.is_maze(path) {
            let error = Error::limit("the folder is stored often enough through other links");
            self.leave_out(path, &error);
            return Ok(None);
        }
        let (mut meta, mut size, id) = match self.describe(path) {
            Ok(Some(described)) => described,
            Ok(None) => {
                self.warn(
                    "skipped_special_file",
                    "device nodes, pipes and sockets are not archived",
                    name,
                );
                return Ok(None);
            }
            Err(e) => {
                self.leave_out(path, &e);
                return Ok(None);
            }
        };
        let Some(name) = self.unique_name(name, path, is_root, meta.kind.is_dir()) else {
            return Ok(None);
        };
        if item.file_name().to_str().is_none() {
            self.warn(
                "name_converted",
                "the name was not Unicode and has been converted",
                name.clone(),
            );
        }
        if let Some(id) = id.filter(|_| self.options.hard_links) {
            match self.first_names.entry(id) {
                Entry::Vacant(place) => {
                    place.insert(name.clone());
                }
                Entry::Occupied(first) => {
                    let target = first.get().clone();
                    meta.kind = EntryKind::Hardlink { target };
                    size = 0;
                }
            }
        }
        self.out.total_bytes = self.out.total_bytes.saturating_add(size);
        self.out.items.push(Item {
            source: path.to_path_buf(),
            path: name.clone(),
            meta,
            size,
        });
        self.ctx
            .limits()
            .check_entries(self.out.items.len() as u64)?;
        Ok(Some(name))
    }

    /// Links can multiply: with two on each of 30 levels there are a billion ways to
    /// the same file. That needs links behind links, so only these are counted.
    fn is_maze(&mut self, folder: &Path) -> bool {
        const MAX_DETOURS: u32 = 16;
        let Ok(real) = fs::canonicalize(folder) else {
            return false;
        };
        let detours = self.detours.entry(real).or_insert(0);
        *detours += 1;
        *detours > MAX_DETOURS
    }

    fn finish(self) -> Collected {
        let mut out = self.out;
        // With a filter, folders are only interesting if something is in them.
        if !self.options.empty_folders || self.include.is_some() {
            drop_empty_folders(&mut out.items);
        }
        for (code, message, entry) in self.warnings {
            self.ctx.warn(code, message, Some(&entry));
        }
        out
    }

    fn leave_out(&mut self, path: &Path, error: &Error) {
        self.out.unreadable.push(Unreadable::new(path, error));
    }

    fn warn(&mut self, code: &'static str, message: impl Into<String>, entry: String) {
        self.warnings.push((code, message.into(), entry));
    }

    /// Whether this is the archive being written, one that it replaces, or a
    /// temporary file of ours.
    fn is_output(&self, item: &DirEntry) -> bool {
        let Some(name) = item.path().file_name() else {
            return false;
        };
        // Finding out the real path of every single file would take long.
        let maybe = item.depth() == 0 || item.path_is_symlink() || self.skip_names.contains(name);
        is_temp_name(name)
            || (maybe && real_path(item.path()).is_some_and(|p| self.skip.contains(&p)))
    }

    /// Archive name of an input itself; empty for `.` and `/`.
    fn root_name(&mut self, input: &Path) -> Result<String> {
        if let Some(base) = &self.options.base {
            let absolute = |p: &Path| std::path::absolute(p).at_path(p);
            // The way that was typed counts, unless ".." makes it unclear.
            let mut relative = path_below(&absolute(input)?, &absolute(base)?);
            if relative.is_none()
                && let (Some(input), Ok(base)) = (location(input), fs::canonicalize(base))
            {
                relative = path_below(&input, &base);
            }
            if let Some(relative) = relative {
                return self.text.entry_path(&relative);
            }
        }
        let real;
        let name = match input.file_name() {
            Some(name) => Some(name),
            None if input.components().next_back() == Some(Component::CurDir) => None,
            // The real name of "..", "dir/.." and the like.
            None => {
                real = fs::canonicalize(input).at_path(input)?;
                real.file_name()
            }
        };
        Ok(name.map_or_else(String::new, |n| self.text.convert(n)))
    }

    /// Metadata and size of a file, folder or link; `None` for anything else. For a file
    /// with several names also what these have in common.
    fn describe(&mut self, path: &Path) -> Result<Option<(Metadata, u64, Option<FileId>)>> {
        let meta = if self.options.follow_symlinks {
            fs::metadata(path)?
        } else {
            fs::symlink_metadata(path)?
        };
        let file_type = meta.file_type();
        let kind = if file_type.is_symlink() {
            // Converted like the names of files, so that the link still fits.
            let target = self.text.convert(fs::read_link(path)?.as_os_str());
            EntryKind::Symlink {
                target: if cfg!(windows) {
                    target.replace('\\', "/")
                } else {
                    target
                },
            }
        } else if file_type.is_dir() {
            EntryKind::Directory
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            return Ok(None);
        };
        let mut described = Metadata {
            kind,
            modified: modified(&meta),
            accessed: meta.accessed().ok().and_then(from_system_time),
            created: meta.created().ok().and_then(from_system_time),
            ..Metadata::default()
        };
        self.system.describe(&meta, &mut described);
        let (size, id) = match file_type.is_file() {
            true => (meta.len(), system::shared_id(&meta)),
            false => (0, None),
        };
        Ok(Some((described, size, id)))
    }

    /// Give a file a name that no other file has. `None` if this very file has been
    /// collected before.
    fn unique_name(
        &mut self,
        name: String,
        path: &Path,
        is_root: bool,
        is_dir: bool,
    ) -> Option<String> {
        let same = |&index: &usize| {
            let known = location(&self.out.items[index].source);
            known.is_some() && known == location(path)
        };
        if self.names.items.get(&name).is_some_and(same) {
            return None;
        }
        let index = self.out.items.len();
        let unique = self.names.claim(&name, index, is_root, is_dir);
        if unique != name {
            self.warn(
                "renamed_duplicate",
                format!("stored as {unique:?} because the name is already taken"),
                name,
            );
        }
        Some(unique)
    }
}

/// What only one kind of system knows about its files.
#[cfg(unix)]
mod system {
    use std::{collections::HashMap, fs, os::unix::fs::MetadataExt};

    use nix::unistd::{Gid, Group, Uid, User};

    use crate::entry::Metadata;

    /// Device and number of a file.
    pub type FileId = (u64, u64);

    /// Tells which file this is if there is another name for it.
    pub fn shared_id(meta: &fs::Metadata) -> Option<FileId> {
        (meta.nlink() > 1).then(|| (meta.dev(), meta.ino()))
    }

    /// Remembers names, because looking them up may involve a server.
    #[derive(Default)]
    pub struct Describer {
        users: HashMap<u32, Option<String>>,
        groups: HashMap<u32, Option<String>>,
    }

    impl Describer {
        pub fn describe(&mut self, meta: &fs::Metadata, out: &mut Metadata) {
            let (uid, gid) = (meta.uid(), meta.gid());
            let user = |id| User::from_uid(Uid::from_raw(id)).ok()?.map(|u| u.name);
            let group = |id| Group::from_gid(Gid::from_raw(id)).ok()?.map(|g| g.name);
            out.unix_mode = Some(meta.mode() & 0o7777);
            out.uid = Some(uid);
            out.gid = Some(gid);
            out.user = self.users.entry(uid).or_insert_with(|| user(uid)).clone();
            out.group = self.groups.entry(gid).or_insert_with(|| group(gid)).clone();
        }
    }
}

#[cfg(windows)]
mod system {
    use std::{fs, os::windows::fs::MetadataExt};

    use crate::entry::Metadata;

    pub type FileId = ();

    /// Files would have to be opened to find that out.
    pub fn shared_id(_meta: &fs::Metadata) -> Option<FileId> {
        None
    }

    #[derive(Default)]
    pub struct Describer {}

    impl Describer {
        pub fn describe(&mut self, meta: &fs::Metadata, out: &mut Metadata) {
            out.dos_attributes = Some(meta.file_attributes());
        }
    }
}

fn modified(meta: &fs::Metadata) -> Option<Timestamp> {
    meta.modified().ok().and_then(from_system_time)
}

/// The part of `path` below `base`, if it can be told without looking at the disk.
fn path_below(path: &Path, base: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(base).ok()?;
    let mut parts = relative.components();
    parts
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| relative.to_path_buf())
}

/// Path without links and `..`, except that a link itself is not followed. Two
/// paths to the same thing have the same location.
fn location(path: &Path) -> Option<PathBuf> {
    let Some(name) = path.file_name() else {
        return fs::canonicalize(path).ok();
    };
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    Some(fs::canonicalize(parent).ok()?.join(name))
}

/// Where a path leads to. The file need not exist.
fn real_path(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().or_else(|| location(path))
}

fn drop_empty_folders(items: &mut Vec<Item>) {
    let mut used: HashSet<String> = HashSet::new();
    for item in items.iter().filter(|i| !i.meta.kind.is_dir()) {
        let mut path = item.path.as_str();
        while let Some((folder, _)) = path.rsplit_once('/')
            && used.insert(folder.to_owned())
        {
            path = folder;
        }
    }
    items.retain(|i| !i.meta.kind.is_dir() || used.contains(&i.path));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "proj/src/main.rs",
            "proj/src/lib.rs",
            "proj/node_modules/x/index.js",
            "proj/.DS_Store",
            "proj/읽어보기.txt",
        ] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "content").unwrap();
        }
        fs::create_dir_all(dir.path().join("proj/empty")).unwrap();
        dir
    }

    fn names(inputs: &[PathBuf], options: &CollectOptions) -> Vec<String> {
        let collected = collect(inputs, options, &[], &Ctx::default()).unwrap();
        assert!(collected.unreadable.is_empty());
        collected.items.into_iter().map(|i| i.path).collect()
    }

    #[test]
    fn collects_recursively_in_a_stable_order() {
        let dir = tree();
        let got = names(&[dir.path().join("proj")], &CollectOptions::default());
        assert_eq!(
            got,
            [
                "proj",
                "proj/empty",
                "proj/node_modules",
                "proj/node_modules/x",
                "proj/node_modules/x/index.js",
                "proj/src",
                "proj/src/lib.rs",
                "proj/src/main.rs",
                "proj/읽어보기.txt",
            ]
        );
    }

    #[test]
    fn filters() {
        let dir = tree();
        let options = CollectOptions {
            exclude: vec!["node_modules".into(), "*.txt".into()],
            ..Default::default()
        };
        let got = names(&[dir.path().join("proj")], &options);
        assert!(
            !got.iter()
                .any(|n| n.contains("node_modules") || n.ends_with(".txt"))
        );
        let options = CollectOptions {
            include: vec!["*.rs".into()],
            ..Default::default()
        };
        assert_eq!(
            names(&[dir.path().join("proj")], &options),
            ["proj", "proj/src", "proj/src/lib.rs", "proj/src/main.rs"]
        );
    }

    #[test]
    fn prefix_base_and_name_clashes() {
        let dir = tree();
        fs::create_dir_all(dir.path().join("other")).unwrap();
        fs::write(dir.path().join("other/lib.rs"), "x").unwrap();
        let inputs = [
            dir.path().join("proj/src/lib.rs"),
            dir.path().join("other/lib.rs"),
        ];
        assert_eq!(
            names(&inputs, &CollectOptions::default()),
            ["lib.rs", "lib (2).rs"]
        );
        let options = CollectOptions {
            base: Some(dir.path().to_path_buf()),
            prefix: Some("top".into()),
            ..Default::default()
        };
        assert_eq!(
            names(&inputs, &options),
            ["top/proj/src/lib.rs", "top/other/lib.rs"]
        );
    }

    #[test]
    fn the_archive_itself_is_never_included() {
        let dir = tree();
        let output = dir.path().join("proj/out.zip");
        fs::write(&output, "old version").unwrap();
        let collected = collect(
            &[dir.path().join("proj")],
            &CollectOptions::default(),
            std::slice::from_ref(&output),
            &Ctx::default(),
        )
        .unwrap();
        assert!(!collected.items.iter().any(|i| i.path.ends_with("out.zip")));
    }

    #[test]
    fn missing_input_is_an_error() {
        let e = collect(
            &["/no/such/thing".into()],
            &CollectOptions::default(),
            &[],
            &Ctx::default(),
        )
        .unwrap_err();
        assert_eq!(e.code(), ErrorCode::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn files_with_several_names_are_stored_once() {
        let dir = tree();
        let proj = dir.path().join("proj");
        fs::hard_link(proj.join("src/main.rs"), proj.join("src/same.rs")).unwrap();
        let collect = |options: &CollectOptions| {
            collect(std::slice::from_ref(&proj), options, &[], &Ctx::default()).unwrap()
        };
        let kind = |collected: &Collected, path: &str| {
            let item = collected.items.iter().find(|item| item.path == path);
            item.map(|item| (item.meta.kind.clone(), item.size))
        };
        let options = CollectOptions::default();
        let once = collect(&options);
        assert_eq!(kind(&once, "proj/src/main.rs"), Some((EntryKind::File, 7)));
        let target = "proj/src/main.rs".to_owned();
        assert_eq!(
            kind(&once, "proj/src/same.rs"),
            Some((EntryKind::Hardlink { target }, 0))
        );
        // A link always refers to something in the archive.
        let options = CollectOptions {
            exclude: vec!["main.rs".to_owned()],
            ..options
        };
        let other = Some((EntryKind::File, 7));
        assert_eq!(kind(&collect(&options), "proj/src/same.rs"), other);
        let options = CollectOptions {
            hard_links: false,
            ..CollectOptions::default()
        };
        assert_eq!(kind(&collect(&options), "proj/src/same.rs"), other);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_stored_as_links_unless_followed() {
        let dir = tree();
        std::os::unix::fs::symlink("src", dir.path().join("proj/link")).unwrap();
        let inputs = [dir.path().join("proj")];
        let collected = collect(&inputs, &CollectOptions::default(), &[], &Ctx::default()).unwrap();
        let link = collected.items.iter().find(|i| i.path == "proj/link");
        assert_eq!(
            link.unwrap().meta.kind,
            EntryKind::Symlink {
                target: "src".into()
            }
        );
        let options = CollectOptions {
            follow_symlinks: true,
            ..Default::default()
        };
        assert!(names(&inputs, &options).contains(&"proj/link/main.rs".to_owned()));
    }
}
