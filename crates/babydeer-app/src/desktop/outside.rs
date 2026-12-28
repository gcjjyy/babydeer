//! Files that were taken out of archives for other programs: opened with a double
//! click, copied, or dragged out of the window.
//!
//! They are in a private folder of this process, below the cache folder of the user.
//! It is removed at the end. What a process that has crashed leaves behind is removed
//! by a later one, unless it looks as if somebody may still miss it.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use babydeer_core::{Entry, Error, ErrorCode, Result, ResultExt};
use serde::Serialize;

use super::{Desktop, Host, archives::Loaded, is_archive_name, last_part, locked};
use crate::{jobs::as_error, kinds::Kind, nested::Stamp, select::clean_path};

/// How often files are looked at. Two looks have to show the same, because programs
/// take a moment to write a file.
const PAUSE: Duration = Duration::from_secs(1);
/// Unsaved work of a program that was ended by force can be found for so long.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Larger files are taken for changed whenever they were written.
const MAX_COMPARED: u64 = 64 << 20;
/// Copied files may still be on their way to another disk when others are copied.
const COPYING: Duration = Duration::from_secs(60 * 60);

/// What happened to an entry that was to be opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Opened {
    /// Its program or, for an archive, another window shows it.
    Opened,
    /// It is a program itself, or a script. It only starts with `confirmed`.
    Program {
        name: String,
        /// What the system calls it, e.g. "Batch file".
        #[serde(rename = "type")]
        type_name: Option<String>,
    },
}

/// Files of these types may do something when they are opened, besides those that are
/// programs by their kind.
const SCRIPTS: &str = "ahk action appinstaller applescript application appref-ms appx bash bat chm \
                       cmd command cpl csh desktop diagcab fish flatpakref gadget hta inf iqy jar \
                       jnlp js jse ksh library-ms lnk mpkg msc msix msixbundle msp mst oxt pif pkg \
                       pl ps1 ps1xml psc1 psm1 py pyw pyz rb reg scf scpt scptd scr sct search-ms \
                       searchconnector-ms settingcontent-ms sh shb shs slk terminal tool url vb \
                       vbe vbs website workflow ws wsc wsf wsh xbap xll zsh";

/// Whether opening a file means that something in it is carried out.
fn is_program(entry: &Entry) -> bool {
    let name = last_part(&entry.path);
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    let is_script = |script: &str| script.eq_ignore_ascii_case(extension);
    match Kind::of(name) {
        Kind::Program => true,
        _ if SCRIPTS.split_whitespace().any(is_script) => true,
        // Programs for Linux and macOS often have no extension, or something like "tool-1.2",
        // but a permission.
        Kind::Other => entry.meta.unix_mode.is_some_and(|mode| mode & 0o111 != 0),
        _ => false,
    }
}

/// Opening files with other programs, and dragging them out of the window.
impl Desktop {
    /// Open an entry with its default program, or in another window if it is an archive.
    /// The host is told when the program has changed the file. If the archive cannot be
    /// changed, the file is read-only.
    pub fn open_entry(&self, archive: u64, entry: &str, confirmed: bool) -> Result<Opened> {
        let loaded = self.archive(archive)?;
        let file = loaded.file(entry).ok_or_else(|| {
            let message = "there is no such file in the archive";
            Error::new(ErrorCode::NotFound, message).with_entry(entry)
        })?;
        if file.encrypted {
            self.unlock(&loaded).map_err(|e| e.with_entry(entry))?;
        }
        let host = &self.window.host;
        let name = last_part(entry);
        if Kind::of(name) == Kind::Archive && is_archive_name(&self.shared.app, name) {
            let mut path = loaded.path().to_path_buf();
            path.extend(clean_path(entry).split('/'));
            host.open_archive(&path)?;
            return Ok(Opened::Opened);
        }
        if !confirmed && is_program(&file) {
            return Ok(Opened::Program {
                name: babydeer_core::display::visible(name).into_owned(),
                type_name: host.type_name(name),
            });
        }
        let outside = &self.shared.outside;
        let known = outside.reuse((archive, loaded.path()), entry, &file, host);
        let path = match known {
            Some(path) => path,
            None => self.take_out_for_a_program(&loaded, entry)?,
        };
        host.open_file(&path)?;
        Ok(Opened::Opened)
    }

    fn take_out_for_a_program(&self, loaded: &Loaded, entry: &str) -> Result<PathBuf> {
        let files = self.unpack_for_others(loaded, &[entry.to_owned()])?;
        let nothing = || Error::internal("the file was not unpacked");
        let path = files.into_iter().next().ok_or_else(nothing)?;
        let details = &loaded.view.details;
        if details.can_edit {
            let archive = (loaded.view.id, loaded.path());
            let host = &self.window.host;
            self.shared.outside.watch(archive, entry, &path, host);
        } else {
            // Better than work that is lost in the end.
            let mut permissions = fs::metadata(&path).at_path(&path)?.permissions();
            permissions.set_readonly(true);
            let _ = fs::set_permissions(&path, permissions);
        }
        Ok(path)
    }

    /// Decide what can be promised before any extraction. Duplicate names, links,
    /// folders and unknown sizes stay on the regular multi-entry extraction path.
    pub fn promised_files(&self, id: u64, paths: &[String], memory: bool) -> Result<Vec<Entry>> {
        use babydeer_core::sanitize::{Platform, sanitize};
        let archive = self.archive(id)?;
        if paths.len() > 256 || paths.is_empty() {
            return Ok(Vec::new());
        }
        let control = self.control();
        // In-memory streams cannot carry a download mark.
        if memory && archive.read(&self.shared.app, &control, |a| Ok(a.origin().is_some()))? {
            return Ok(Vec::new());
        }
        let mut budget = control.limits.max_total_bytes.unwrap_or(u64::MAX);
        if memory {
            budget = budget.min(32 << 20);
        }
        let mut files = Vec::new();
        let mut names = std::collections::HashSet::new();
        for path in paths {
            let Some(file) = archive.file(path).filter(Entry::is_file) else {
                return Ok(Vec::new());
            };
            let Some(size) = file.size else {
                return Ok(Vec::new());
            };
            let name = file.name();
            let platform = if memory {
                Platform::Windows
            } else {
                Platform::MacOs
            };
            if size > budget
                || (memory && size > 16 << 20)
                || name.is_empty()
                || name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control)
                || !names.insert(name.to_lowercase())
                || !sanitize(name, platform)
                    .is_ok_and(|p| !p.changed() && p.components().len() == 1)
            {
                return Ok(Vec::new());
            }
            budget -= size;
            files.push(file);
        }
        Ok(files)
    }

    /// Resolve the handle again at drop time. A closed or changed archive cannot
    /// supply data to a drag that started while it was open.
    pub fn deliver_file(&self, id: u64, file: &Entry, target: &Path) -> Result<()> {
        let control = self.control();
        let ctx = babydeer_core::Ctx::builder()
            .cancel(control.cancel.clone())
            .limits(control.limits)
            .build();
        self.archive(id)?
            .read(&self.shared.app, &control, |archive| {
                if archive.entries().get(file.index) != Some(file) {
                    return Err(Error::cancelled());
                }
                archive.deliver_file(file.index, target, &ctx)
            })
    }

    /// Windows virtual file. Read through the engine's output meter, with a
    /// separate per-file cap even if the entry announces a smaller size.
    pub fn promised_bytes(&self, id: u64, file: &Entry) -> Result<Vec<u8>> {
        let control = self.control();
        let ctx = babydeer_core::Ctx::builder()
            .cancel(control.cancel.clone())
            .limits(control.limits)
            .build();
        self.archive(id)?
            .read(&self.shared.app, &control, |archive| {
                if archive.origin().is_some()
                    || !file.is_file()
                    || archive.entries().get(file.index) != Some(file)
                {
                    return Err(Error::cancelled());
                }
                let size = file
                    .size
                    .filter(|&n| n <= 16 << 20)
                    .ok_or_else(Error::cancelled)?;
                let (bytes, truncated) = archive.read_to_vec(file.index, size, &ctx)?;
                if truncated || bytes.len() as u64 != size {
                    return Err(Error::cancelled());
                }
                Ok(bytes)
            })
    }

    /// Unpack entries into a private folder, for dragging them out of the window.
    /// Returns the files and folders in it.
    pub fn take_out(&self, archive: u64, entries: &[String]) -> Result<Vec<PathBuf>> {
        let loaded = self.archive(archive)?;
        self.unpack_for_others(&loaded, entries)
    }

    fn unpack_for_others(&self, loaded: &Loaded, entries: &[String]) -> Result<Vec<PathBuf>> {
        let folder = self.shared.outside.new_folder()?;
        let done = self.unpack_into(&folder, loaded, entries, &self.control());
        match done.error {
            None if !done.outputs.is_empty() => Ok(done.outputs),
            None => Err(Error::cancelled()),
            Some(problem) => {
                let _ = fs::remove_dir_all(&folder);
                // The first file that failed says more than that some have.
                Err(as_error(done.problems.first().unwrap_or(&problem)))
            }
        }
    }
}

pub(super) struct Outside {
    /// Where the folder of this process is made.
    place: Option<PathBuf>,
    root: Mutex<Option<Root>>,
    last: AtomicU64,
    files: Mutex<Files>,
    copied: Mutex<Vec<(Instant, PathBuf)>>,
}

/// What the names of our folders begin with.
const PREFIX: &str = "babydeer-";

/// The folder of this process.
struct Root {
    folder: PathBuf,
    /// Locked as long as the process lives.
    lock: File,
    lock_path: PathBuf,
}

/// Files that were opened with their programs.
#[derive(Default)]
struct Files {
    list: Vec<Taken>,
    /// There is a thread that looks at them.
    watched: bool,
}

/// A file that was opened with its program.
struct Taken {
    archive: PathBuf,
    id: u64,
    entry: String,
    file: PathBuf,
    host: Arc<dyn Host>,
    /// What the archive has.
    saved: Version,
    /// How it was at the last look, and when the window was told about it.
    seen: Option<Stamp>,
    told: Option<Stamp>,
}

impl Taken {
    fn is(&self, archive: &Path, entry: &str) -> bool {
        self.archive == archive && self.entry == entry
    }
}

/// A file as it was at some time.
#[derive(Clone, Copy)]
pub(super) struct Version {
    stamp: Option<Stamp>,
    /// Many programs write files that nobody has changed. `None` for large files.
    content: Option<blake3::Hash>,
}

impl Version {
    fn of(file: &Path) -> Self {
        let small = fs::metadata(file).is_ok_and(|m| m.len() <= MAX_COMPARED);
        let content = || {
            let mut hasher = blake3::Hasher::new();
            hasher.update_reader(File::open(file).ok()?).ok()?;
            Some(hasher.finalize())
        };
        Version {
            stamp: Stamp::of(file),
            content: small.then(content).flatten(),
        }
    }

    /// Whether this version has something the other one has not.
    fn is_news_to(&self, old: &Version) -> bool {
        match (self.content, old.content) {
            (Some(new), Some(old)) => new != old,
            _ => self.stamp.is_some() && self.stamp != old.stamp,
        }
    }
}

/// Whether a file has the content of an entry, as far as the archive tells.
fn is_same(file: &Path, entry: &Entry) -> bool {
    let len = fs::metadata(file).ok().map(|m| m.len());
    if len.is_none() || entry.size.is_some_and(|size| Some(size) != len) {
        return false;
    }
    let Some(expected) = entry.crc32 else {
        return true;
    };
    let checksum = || {
        let mut file = File::open(file).ok()?;
        let mut hasher = crc32fast::Hasher::new();
        let mut buffer = vec![0; 64 << 10];
        loop {
            match file.read(&mut buffer).ok()? {
                0 => return Some(hasher.finalize()),
                n => hasher.update(buffer.get(..n)?),
            }
        }
    };
    checksum() == Some(expected)
}

impl Outside {
    pub fn new(place: Option<PathBuf>) -> Self {
        Outside {
            place,
            root: Mutex::default(),
            last: AtomicU64::new(0),
            files: Mutex::default(),
            copied: Mutex::default(),
        }
    }

    fn files(&self) -> MutexGuard<'_, Files> {
        locked(&self.files)
    }

    /// An empty folder that nobody else can look into.
    pub fn new_folder(&self) -> Result<PathBuf> {
        let mut root = locked(&self.root);
        let root = match &mut *root {
            Some(root) => root,
            none => none.insert(self.make_root()?),
        };
        let number = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let folder = root.folder.join(number.to_string());
        fs::create_dir_all(&folder).at_path(&folder)?;
        Ok(folder)
    }

    fn make_root(&self) -> Result<Root> {
        let place = match &self.place {
            Some(place) => {
                fs::create_dir_all(place).at_path(place)?;
                clean_up(place);
                place.clone()
            }
            None => std::env::temp_dir(),
        };
        // The lock comes first, so that nobody takes the folder for abandoned.
        let mut lock = tempfile::Builder::new();
        let lock = lock.prefix(PREFIX).suffix(".lock").tempfile_in(&place);
        let (lock, lock_path) = lock.at_path(&place)?.keep().map_err(|e| e.error)?;
        let _ = lock.lock();
        let folder = lock_path.with_extension("");
        make_private(&folder).at_path(&folder)?;
        Ok(Root {
            folder,
            lock,
            lock_path,
        })
    }

    /// The file that was made from an entry before.
    pub fn file(&self, archive: &Path, entry: &str) -> Option<PathBuf> {
        let files = self.files();
        let taken = files.list.iter().find(|taken| taken.is(archive, entry))?;
        taken.file.exists().then(|| taken.file.clone())
    }

    /// The same for opening it again. If it is not what the archive has, it only counts if
    /// there are changes in it that would be lost otherwise.
    fn reuse(
        &self,
        archive: (u64, &Path),
        entry: &str,
        content: &Entry,
        host: &Arc<dyn Host>,
    ) -> Option<PathBuf> {
        let mut files = self.files();
        let mut known = files.list.iter_mut();
        let taken = known.find(|taken| taken.is(archive.1, entry))?;
        let now = Version::of(&taken.file);
        let has_changes = now.stamp.is_some() && now.is_news_to(&taken.saved);
        if !has_changes && !is_same(&taken.file, content) {
            return None;
        }
        taken.id = archive.0;
        taken.host = Arc::clone(host);
        if has_changes {
            // This window has not heard of them yet.
            taken.told = None;
        }
        Some(taken.file.clone())
    }

    /// Tell the window when a file is changed by another program.
    pub fn watch(
        self: &Arc<Self>,
        archive: (u64, &Path),
        entry: &str,
        file: &Path,
        host: &Arc<dyn Host>,
    ) {
        let saved = Version::of(file);
        let mut files = self.files();
        files.list.retain(|taken| !taken.is(archive.1, entry));
        files.list.push(Taken {
            archive: archive.1.to_path_buf(),
            id: archive.0,
            entry: entry.to_owned(),
            file: file.to_path_buf(),
            host: Arc::clone(host),
            saved,
            seen: saved.stamp,
            told: saved.stamp,
        });
        if !files.watched {
            let this = Arc::downgrade(self);
            let watcher = thread::Builder::new().name("opened files".into());
            // Without it, changes are only taken back when somebody asks for it.
            files.watched = watcher.spawn(move || keep_watching(&this)).is_ok();
        }
    }

    /// The files of these entries as they are now.
    pub fn versions(&self, archive: &Path, entries: &[String]) -> Vec<(String, Version)> {
        let files = self.files();
        let version = |entry: &String| {
            let taken = files.list.iter().find(|taken| taken.is(archive, entry))?;
            Some((entry.clone(), Version::of(&taken.file)))
        };
        entries.iter().filter_map(version).collect()
    }

    /// The archive has these versions now.
    pub fn set_saved(&self, archive: &Path, versions: Vec<(String, Version)>) {
        let mut files = self.files();
        for (entry, version) in versions {
            let mut known = files.list.iter_mut();
            if let Some(taken) = known.find(|taken| taken.is(archive, &entry)) {
                taken.saved = version;
                taken.told = version.stamp;
            }
        }
    }

    /// An entry or its folder has got another name.
    pub fn rename(&self, archive: &Path, from: &str, to: &str) {
        let mut files = self.files();
        for taken in files.list.iter_mut().filter(|t| t.archive == archive) {
            let rest = taken.entry.strip_prefix(from);
            if let Some(rest) = rest.filter(|rest| rest.is_empty() || rest.starts_with('/')) {
                taken.entry = format!("{to}{rest}");
            }
        }
    }

    /// Whether files of this window have changes that are not in their archives. It is told
    /// about those it does not know yet.
    pub fn has_changes(&self, host: &Arc<dyn Host>) -> bool {
        let mut has_changes = false;
        let mut news = Vec::new();
        let mut files = self.files();
        for taken in files.list.iter_mut().filter(|t| Arc::ptr_eq(&t.host, host)) {
            let now = Stamp::of(&taken.file);
            // Reading a file takes longer than looking at its date.
            if now.is_none()
                || now == taken.saved.stamp
                || !Version::of(&taken.file).is_news_to(&taken.saved)
            {
                continue;
            }
            has_changes = true;
            if taken.told != now {
                taken.told = now;
                news.push((taken.id, taken.entry.clone()));
            }
        }
        drop(files);
        for (id, entry) in news {
            host.entry_changed(id, &entry);
        }
        has_changes
    }

    /// Look at all files and tell the windows about the ones that were changed. Returns
    /// whether there is anything to look at next time.
    fn look(&self) -> bool {
        let mut news = Vec::new();
        let mut files = self.files();
        for taken in &mut files.list {
            // Many programs replace a file, so there may be none for a moment.
            let Some(now) = Stamp::of(&taken.file) else {
                continue;
            };
            let settled = taken.seen.replace(now) == Some(now);
            if !settled || taken.told == Some(now) {
                continue;
            }
            taken.told = Some(now);
            if Version::of(&taken.file).is_news_to(&taken.saved) {
                news.push((Arc::clone(&taken.host), taken.id, taken.entry.clone()));
            }
        }
        files.watched = !files.list.is_empty();
        let go_on = files.watched;
        drop(files);
        for (host, id, entry) in news {
            host.entry_changed(id, &entry);
        }
        go_on
    }

    /// Remember the files on the clipboard, and remove those from long ago.
    pub fn set_copied(&self, folder: PathBuf) {
        let mut copied = locked(&self.copied);
        copied.retain(|(time, folder)| {
            let is_needed = time.elapsed() < COPYING;
            if !is_needed {
                let _ = fs::remove_dir_all(folder);
            }
            is_needed
        });
        copied.push((Instant::now(), folder));
    }

    /// Remove everything, except for changes that are not in the archive.
    pub fn clear(&self) {
        let files = std::mem::take(&mut self.files().list);
        let is_unsaved = |taken: &&Taken| Version::of(&taken.file).is_news_to(&taken.saved);
        let unsaved: Vec<PathBuf> = files
            .iter()
            .filter(is_unsaved)
            .filter_map(|taken| Some(taken.file.parent()?.to_path_buf()))
            .collect();
        let Some(root) = locked(&self.root).take() else {
            return;
        };
        for folder in fs::read_dir(&root.folder).into_iter().flatten().flatten() {
            if !unsaved.contains(&folder.path()) {
                let _ = fs::remove_dir_all(folder.path());
            }
        }
        drop(root.lock);
        // Fails if something is left, which a later process takes care of.
        if fs::remove_dir(&root.folder).is_ok() {
            let _ = fs::remove_file(&root.lock_path);
        }
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        self.clear();
    }
}

fn keep_watching(outside: &Weak<Outside>) {
    loop {
        thread::sleep(PAUSE);
        let go_on = outside.upgrade().is_some_and(|outside| outside.look());
        if !go_on {
            break;
        }
    }
}

fn make_private(folder: &Path) -> std::io::Result<()> {
    #[cfg_attr(
        not(unix),
        expect(unused_mut, reason = "the folder of the user is private")
    )]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// Remove what processes have left behind that do not run any more.
fn clean_up(place: &Path) {
    for found in fs::read_dir(place).into_iter().flatten().flatten() {
        let lock_path = found.path();
        let is_ours = found.file_name().to_string_lossy().starts_with(PREFIX);
        if !is_ours || lock_path.extension().is_none_or(|e| e != "lock") {
            continue;
        }
        let folder = lock_path.with_extension("");
        let is_free = File::open(&lock_path).is_ok_and(|lock| lock.try_lock().is_ok());
        if is_free && !is_recent(&folder) {
            let _ = fs::remove_dir_all(&folder);
            if !folder.exists() {
                let _ = fs::remove_file(&lock_path);
            }
        }
    }
}

/// Whether there are files somebody may still be looking for.
fn is_recent(folder: &Path) -> bool {
    let files = walkdir::WalkDir::new(folder).into_iter().flatten();
    let times = files
        .filter(|f| f.file_type().is_file())
        .filter_map(|f| f.metadata().ok()?.modified().ok());
    let oldest = SystemTime::now() - KEPT;
    times.max().is_some_and(|latest| latest > oldest)
}
