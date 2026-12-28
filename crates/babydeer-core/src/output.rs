//! Atomic, optionally multi-volume output.
//!
//! Archives are written to temporary files next to their destination and only
//! renamed into place once complete, so an interrupted or failed operation
//! never leaves a half-written archive behind or damages an existing one.
//!
//! Whatever could prevent the archive from getting its name is looked for before
//! the work begins. In the end [`Output::commit`] first makes sure that all data
//! has arrived on the disk, because that is where a lack of space shows up. Only
//! then the files to be replaced step aside, the new ones take their places, and
//! the old ones are deleted. If a rename fails, all others are undone, and the
//! finished archive is left under its temporary name.

use std::{
    collections::BTreeSet,
    fmt,
    fs::{self, File},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    panic::resume_unwind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use tempfile::TempPath;

pub(crate) use crate::fsutil::create_new;
use crate::{
    error::{Error, ErrorCode, Result, ResultExt},
    format::FormatHandler,
    fsutil::{self, Capacity},
    source::{SharedSource, SourceExt},
    writer::CreateOptions,
};

/// Smallest accepted volume size; leaves room for headers of every format.
pub const MIN_VOLUME_SIZE: u64 = 64 * 1024;
/// Protects against typos like "1k" on a huge input.
const MAX_VOLUMES: u32 = 9_999;
/// How many missing volumes in a row mean that there are no more. A volume behind
/// a smaller gap is taken for a sign that the archive is incomplete.
pub(crate) const VOLUME_GAP: u32 = 12;

/// Windows refuses to start programs that are larger.
const LARGEST_PROGRAM: u64 = u32::MAX as u64;

const BUFFER: usize = 256 * 1024;
/// How many volumes are flushed to the disk at the same time.
const SYNC_THREADS: usize = 8;

/// Computes the name of volume `index` out of `count` from the chosen path.
pub type VolumeNaming = Arc<dyn Fn(&Path, u32, u32) -> PathBuf + Send + Sync>;

/// The names an archive may use, and the files that have one of them already.
struct Names {
    /// The name chosen by the user. An archive that fits into one volume keeps it.
    path: PathBuf,
    /// `None` if the archive is not to be split.
    naming: Option<VolumeNaming>,
    /// The number of volume names that have been looked at.
    checked: u32,
    taken: BTreeSet<PathBuf>,
    /// Input volumes of a conversion. Even obsolete output volumes are removed.
    protected: BTreeSet<PathBuf>,
}

impl Names {
    fn new(path: PathBuf, naming: Option<VolumeNaming>) -> Self {
        Names {
            path,
            naming,
            checked: 0,
            taken: BTreeSet::new(),
            protected: BTreeSet::new(),
        }
    }

    fn folder(&self) -> &Path {
        folder_of(&self.path)
    }

    /// The final name of volume `index` out of `count`.
    fn volume(&self, index: u32, count: u32) -> PathBuf {
        match &self.naming {
            Some(naming) if count > 1 => naming(&self.path, index, count),
            _ => self.path.clone(),
        }
    }

    /// Whether it is the last volume that gets the chosen name, as in ZIP archives.
    fn end_with_chosen(&self) -> bool {
        self.naming.is_some() && self.volume(1, 2) == self.path
    }

    /// Look for files that have one of the names. Volumes are searched as far
    /// behind the first `count` ones as readers do it.
    fn look(&mut self, count: u32) -> Result<()> {
        self.look_at(self.path.clone())?;
        if self.naming.is_some() {
            let mut end = count.saturating_add(VOLUME_GAP);
            while self.checked < end.min(MAX_VOLUMES) {
                let index = self.checked;
                self.checked += 1;
                if self.look_at(self.volume(index, u32::MAX))? {
                    end = end.max(self.checked + VOLUME_GAP);
                }
            }
        }
        Ok(())
    }

    fn look_at(&mut self, name: PathBuf) -> Result<bool> {
        if fs::symlink_metadata(&name).is_err() {
            return Ok(false);
        }
        let message = match fs::metadata(&name) {
            Ok(meta) if meta.is_file() => {
                if !self.protected.is_empty() && self.protected.contains(&resolved(&name)) {
                    return Err(Error::invalid_argument(
                        "the new archive cannot take the place of the one it is made from",
                    )
                    .with_path(&self.path));
                }
                self.taken.insert(name);
                return Ok(true);
            }
            Ok(meta) if meta.is_dir() => "a folder with this name is in the way",
            _ => "something with this name is in the way, and it is not a file",
        };
        Err(already_exists(message).with_path(name))
    }
}

fn resolved(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A part of the archive, or all of it if it is not split.
struct Volume {
    /// Only the volume being written is open; a split archive may have thousands.
    file: Option<BufWriter<File>>,
    temp: TempPath,
    /// See [`fsutil::reports_late`].
    reports_late: bool,
    /// Size of the program in front of the archive data.
    stub: u64,
    /// Offset of this volume in the concatenation of all volumes.
    start: u64,
    len: u64,
}

impl Volume {
    fn open(&mut self) -> io::Result<&mut BufWriter<File>> {
        let file = match self.file.take() {
            Some(file) => file,
            None => {
                let file = File::options().write(true).open(&self.temp)?;
                BufWriter::with_capacity(BUFFER, file)
            }
        };
        Ok(self.file.insert(file))
    }

    /// Close the file for the time being. A file system that accepts data it cannot
    /// store has to say so now; everything else is up to [`sync`](Volume::sync).
    fn close(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.take() {
            let file = file.into_inner().map_err(|e| e.into_error())?;
            if self.reports_late {
                fsutil::settle(&file)?;
            }
        }
        Ok(())
    }

    /// Close the file after making sure that nothing is missing in it.
    fn sync(&mut self) -> io::Result<()> {
        self.open()?;
        match self.file.take() {
            Some(file) => fsutil::sync(&file.into_inner().map_err(|e| e.into_error())?),
            None => Ok(()),
        }
    }
}

/// Destination of an archive writer: a seekable stream over all volumes.
///
/// In a self-extracting archive a program stands in front of the archive data.
/// All positions and sizes seen by the writer leave it out.
pub struct Output {
    names: Names,
    volume_size: Option<u64>,
    /// The file system does not allow larger files.
    largest_file: Option<u64>,
    /// The same for the volume with a program in it.
    largest_program: u64,
    reports_late: bool,
    auto_split: bool,
    overwrite: bool,
    volumes: Vec<Volume>,
    current: usize,
    /// Position inside the current volume.
    pos: u64,
    /// After an error nobody knows what is in the files, so it is the end.
    failure: Option<Error>,
}

impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output")
            .field("path", &self.names.path)
            .field("volume_size", &self.volume_size)
            .field("volumes", &self.volumes.len())
            .finish_non_exhaustive()
    }
}

impl Output {
    /// Prepare to write `path`. Nothing appears under that name before
    /// [`commit`](Output::commit).
    ///
    /// If `path` is a symbolic link, the file it leads to is overwritten. A split
    /// archive also replaces all volumes of an older one, and a file with the
    /// plain name.
    pub fn create(
        path: impl AsRef<Path>,
        volume_size: Option<u64>,
        overwrite: bool,
        naming: VolumeNaming,
    ) -> Result<Self> {
        Self::create_protecting(path.as_ref(), volume_size, overwrite, naming, &[])
    }

    pub(crate) fn create_protecting(
        path: &Path,
        volume_size: Option<u64>,
        overwrite: bool,
        naming: VolumeNaming,
        protected: &[PathBuf],
    ) -> Result<Self> {
        if path.file_name().is_none() {
            return Err(Error::invalid_argument("the archive needs a file name").with_path(path));
        }
        if let Some(size) = volume_size
            && size < MIN_VOLUME_SIZE
        {
            return Err(Error::invalid_argument(format!(
                "volumes must be at least {MIN_VOLUME_SIZE} bytes"
            )));
        }
        let path = if overwrite {
            behind_link(path)?
        } else {
            path.to_path_buf()
        };
        let mut names = Names::new(path, volume_size.map(|_| naming));
        names.protected = protected.iter().map(|p| resolved(p)).collect();
        let largest_file = Capacity::of(names.folder()).largest_file;
        if let (Some(size), Some(limit)) = (volume_size, largest_file)
            && size > limit
        {
            return Err(Capacity::file_too_large(limit).with_path(names.folder()));
        }
        let mut output = Output {
            reports_late: fsutil::reports_late(names.folder()),
            names,
            volume_size,
            largest_file,
            largest_program: LARGEST_PROGRAM,
            auto_split: true,
            overwrite,
            volumes: Vec::new(),
            current: 0,
            pos: 0,
            failure: None,
        };
        output.open_volume()?;
        Ok(output)
    }

    /// The naming scheme that a format usually has.
    pub fn naming_of(handler: &Arc<dyn FormatHandler>) -> VolumeNaming {
        let handler = Arc::clone(handler);
        Arc::new(move |path, index, count| handler.volume_name(path, index, count))
    }

    /// The naming scheme for an archive with these options.
    pub fn naming_for(handler: &Arc<dyn FormatHandler>, options: &CreateOptions) -> VolumeNaming {
        let other = handler.volume_naming(options);
        other.unwrap_or_else(|| Self::naming_of(handler))
    }

    /// Put a program in front of the archive, which makes it self-extracting.
    /// Only possible before anything else is written.
    ///
    /// In a split archive the program is in the first volume. If that is not the one
    /// with the chosen name, nobody could start it, so writing fails at once.
    pub fn set_stub(&mut self, stub: &SharedSource) -> Result<()> {
        let size = stub.size();
        if self
            .volume_size
            .is_some_and(|v| v < size.saturating_add(MIN_VOLUME_SIZE))
        {
            return Err(Error::invalid_argument(format!(
                "volumes must be at least {} bytes, because the first one contains the program",
                size.saturating_add(MIN_VOLUME_SIZE)
            )));
        }
        let [first] = self.volumes.as_mut_slice() else {
            return Err(Error::internal("the program has to come first"));
        };
        if first.stub + first.len > 0 {
            return Err(Error::internal("the program has to come first"));
        }
        if io::copy(&mut stub.cursor(), first.open()?)? != size {
            return Err(Error::truncated("the program could not be read completely"));
        }
        first.stub = size;
        Ok(())
    }

    /// Formats with their own per-volume headers turn this off and call
    /// [`next_volume`](Output::next_volume) themselves.
    pub fn set_auto_split(&mut self, auto_split: bool) {
        self.auto_split = auto_split;
    }

    /// The size the user has chosen. How much still fits into a volume is told by
    /// [`volume_remaining`](Output::volume_remaining).
    pub fn volume_size(&self) -> Option<u64> {
        self.volume_size
    }

    /// Zero-based number of the volume being written.
    pub fn volume_index(&self) -> u32 {
        self.current as u32
    }

    /// The folder the archive is created in, which is also the best place for
    /// temporary files that may become as large as the archive.
    pub fn folder(&self) -> &Path {
        self.names.folder()
    }

    /// Position within the current volume.
    pub fn volume_position(&self) -> u64 {
        self.pos
    }

    /// Bytes that still fit into the current volume; `None` when not splitting.
    pub fn volume_remaining(&self) -> Option<u64> {
        let used = self.volumes[self.current].stub + self.pos;
        self.volume_size.map(|size| size.saturating_sub(used))
    }

    /// Position in the concatenation of all volumes.
    pub fn position(&self) -> u64 {
        self.volumes[self.current].start + self.pos
    }

    /// Total bytes written to all volumes.
    pub fn len(&self) -> u64 {
        self.volumes.last().map_or(0, |v| v.start + v.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Close the current volume and continue in a new one.
    pub fn next_volume(&mut self) -> Result<()> {
        if self.volume_size.is_none() {
            return Err(Error::internal("the archive is not being split"));
        }
        self.guarded(|output| {
            output.volumes[output.current].close()?;
            Ok(output.open_volume()?)
        })?;
        Ok(())
    }

    /// Fail if a file has one of the names of so many volumes and has to stay.
    fn check_names(&mut self, count: u32) -> Result<()> {
        self.names.look(count)?;
        match self.names.taken.first() {
            Some(taken) if !self.overwrite => {
                Err(already_exists("the file already exists").with_path(taken))
            }
            _ => Ok(()),
        }
    }

    /// Take back everything behind the first `len` bytes and go on from there. For
    /// entries that turn out to be unreadable after a part has been written.
    pub fn truncate(&mut self, len: u64) -> Result<()> {
        if len > self.len() {
            return Err(Error::internal("the archive is shorter than that"));
        }
        self.guarded(|output| {
            output.volumes[output.current].close()?;
            // Volumes that are not needed any more vanish with their temporary files.
            let needed = output.volumes.partition_point(|v| v.start < len).max(1);
            output.volumes.truncate(needed);
            output.current = needed - 1;
            let volume = &mut output.volumes[output.current];
            output.pos = len - volume.start;
            volume.len = output.pos;
            let end = volume.stub + volume.len;
            let file = volume.open()?;
            file.get_ref().set_len(end)?;
            file.seek(SeekFrom::Start(end))?;
            Ok(())
        })?;
        Ok(())
    }

    /// Fill the buffer with what has been written at a position. The place for the next
    /// bytes stays where it is.
    pub fn read_at(&mut self, mut at: u64, buf: &mut [u8]) -> Result<()> {
        let end = at.checked_add(buf.len() as u64);
        if end.is_none_or(|end| end > self.len()) {
            return Err(Error::internal("the archive is shorter than that"));
        }
        self.guarded(|output| {
            if let Some(file) = &mut output.volumes[output.current].file {
                file.flush()?;
            }
            let mut buf = buf;
            while !buf.is_empty() {
                // The last volume starting at or before the position.
                let index = output.volumes.partition_point(|v| v.start <= at) - 1;
                let volume = &output.volumes[index];
                let offset = at - volume.start;
                let room = usize::try_from(volume.len - offset).unwrap_or(usize::MAX);
                let (part, rest) = buf.split_at_mut(room.min(buf.len()));
                let mut file = File::open(&volume.temp)?;
                file.seek(SeekFrom::Start(volume.stub + offset))?;
                file.read_exact(part)?;
                at += part.len() as u64;
                buf = rest;
            }
            Ok(())
        })?;
        Ok(())
    }

    fn open_volume(&mut self) -> Result<()> {
        let index = self.volumes.len() as u32;
        if index >= MAX_VOLUMES {
            return Err(too_many_volumes());
        }
        self.check_names(index + 1)?;
        let (file, temp) = match self.volumes.first() {
            None => fsutil::create_temp(self.names.folder()),
            // Names that belong together, in case somebody has to find them.
            Some(first) => {
                let path = first.temp.with_extension(format!("{}.tmp", index + 1));
                create_new(&path).and_then(|file| Ok((file, TempPath::try_from_path(path)?)))
            }
        }
        .at_path(self.names.folder())?;
        if let Some(Ok(old)) = self.names.taken.first().map(fs::metadata) {
            // Not every file system has permissions.
            let _ = fsutil::keep_private(&old, &temp);
        }
        self.volumes.push(Volume {
            file: Some(BufWriter::with_capacity(BUFFER, file)),
            temp,
            reports_late: self.reports_late,
            stub: 0,
            start: self.len(),
            len: 0,
        });
        self.current = self.volumes.len() - 1;
        self.pos = 0;
        Ok(())
    }

    /// Run an operation that changes files, unless one has failed before.
    fn guarded<T>(&mut self, action: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone().into());
        }
        action(self).map_err(|e| {
            if e.kind() == io::ErrorKind::Interrupted {
                return e;
            }
            let failure = Error::from(e).with_path(&self.names.path);
            self.failure = Some(failure.clone());
            failure.into()
        })
    }

    /// Move all volumes to their final names and return those names.
    pub fn commit(mut self) -> Result<Vec<PathBuf>> {
        if let Some(failure) = self.failure.take() {
            return Err(failure);
        }
        self.sync().at_path(&self.names.path)?;
        let count = self.volumes.len() as u32;
        let names: Vec<_> = (0..count).map(|i| self.names.volume(i, count)).collect();
        match self.put_in_place(&names) {
            Ok(()) => Ok(names),
            Err(e) => Err(self.keep_finished(&e)),
        }
    }

    /// Wait until everything has arrived on the disk. For thousands of small volumes
    /// this would take minutes one after the other, but hardly longer for several at
    /// the same time than for a single one.
    fn sync(&mut self) -> io::Result<()> {
        let threads = self.volumes.len().min(SYNC_THREADS);
        let volumes = Mutex::new(self.volumes.iter_mut());
        let work_off = || {
            loop {
                let next = volumes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .next();
                match next {
                    Some(volume) => volume.sync()?,
                    None => return Ok(()),
                }
            }
        };
        thread::scope(|scope| {
            let helpers: Vec<_> = (1..threads).map(|_| scope.spawn(work_off)).collect();
            helpers.into_iter().fold(work_off(), |result, helper| {
                let other = helper.join().unwrap_or_else(|panic| resume_unwind(panic));
                result.and(other)
            })
        })
    }

    /// Give the finished files their names, or leave everything as it was.
    fn put_in_place(&mut self, names: &[PathBuf]) -> Result<()> {
        // Some time has passed since the names were looked at.
        let taken = &mut self.names.taken;
        taken.retain(|name| fs::symlink_metadata(name).is_ok());
        for name in names {
            if self.names.look_at(name.clone())? && !self.overwrite {
                return Err(already_exists("the file already exists").with_path(name));
            }
        }
        for (volume, name) in self.volumes.iter().zip(names) {
            // Not every file system has owners and permissions.
            if let Ok(old) = fs::symlink_metadata(name)
                && old.is_file()
            {
                let _ = fsutil::inherit_access(name, &old, &volume.temp);
            }
            if volume.stub > 0 {
                let _ = fsutil::make_executable(&volume.temp);
            }
        }
        let old: Vec<&PathBuf> = self.names.taken.iter().collect();
        if let ([volume], [name], [old]) = (&*self.volumes, names, &*old)
            && name == *old
        {
            // The usual case, in which there is an archive at any moment.
            fsutil::replace_archive(&volume.temp, name).at_path(name)?;
            fsutil::sync_folder(self.names.folder());
            return Ok(());
        }

        let aside: Vec<PathBuf> = (1..=old.len())
            .map(|n| self.volumes[0].temp.with_extension(format!("old{n}.tmp")))
            .collect();
        let leaving = old
            .iter()
            .zip(&aside)
            .map(|(old, aside)| (&***old, &**aside));
        let coming = self
            .volumes
            .iter()
            .zip(names)
            .map(|(v, name)| (&*v.temp, &**name));
        let moves: Vec<(&Path, &Path)> = leaving.chain(coming).collect();
        for (done, &(from, to)) in moves.iter().enumerate() {
            if let Err(e) = fsutil::rename_new(from, to) {
                for (from, to) in moves[..done].iter().rev() {
                    let _ = fsutil::rename_new(to, from);
                }
                return Err(e).at_path(if done < old.len() { from } else { to });
            }
        }
        fsutil::sync_folder(self.names.folder());
        for old in &aside {
            let _ = fsutil::remove(old);
        }
        Ok(())
    }

    /// The work is done and the disk has room for it, so do not throw it away just
    /// because of a name.
    fn keep_finished(mut self, error: &Error) -> Error {
        for volume in &mut self.volumes {
            volume.temp.disable_cleanup(true);
        }
        let place = self.volumes[0].temp.display();
        let place = match self.volumes.len() {
            1 => format!("the finished archive has been left in {place}"),
            count => format!("its {count} finished volumes have been left in {place} and so on"),
        };
        let result = Error::new(error.code(), format!("{}; {place}", error.message()));
        match error.path() {
            Some(path) => result.with_path(path),
            None => result,
        }
    }
}

/// Existing files that would be replaced by a new archive. They must not become
/// a part of it.
pub fn files_to_replace(
    path: &Path,
    volume_size: Option<u64>,
    naming: VolumeNaming,
) -> Vec<PathBuf> {
    let path = behind_link(path).unwrap_or_else(|_| path.to_path_buf());
    let mut names = Names::new(path, volume_size.map(|_| naming));
    // An obstacle is reported when the archive is created.
    let _ = names.look(1);
    names.taken.into_iter().collect()
}

/// Fail if an archive that is known to have at least `size` bytes cannot be
/// stored at `path`.
pub fn check_room(path: &Path, size: u64, volume_size: Option<u64>) -> Result<()> {
    if volume_size.is_some_and(|v| size / v.max(1) >= u64::from(MAX_VOLUMES)) {
        return Err(too_many_volumes());
    }
    let path = resolved(path);
    let folder = folder_of(&path);
    let largest = volume_size.unwrap_or(size).min(size);
    Capacity::of(folder).check(size, largest).at_path(folder)
}

fn too_many_volumes() -> Error {
    Error::limit(format!(
        "the archive would need more than {MAX_VOLUMES} volumes"
    ))
}

/// The folder a file is in.
pub(crate) fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    }
}

/// People who have a link to an archive want to change that archive, not to get
/// a second one in place of the link.
fn behind_link(path: &Path) -> Result<PathBuf> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
        return Ok(path.to_path_buf());
    }
    fs::canonicalize(path).map_err(|e| {
        Error::new(
            Error::from(e).code(),
            "the symbolic link does not lead to a file",
        )
        .with_path(path)
    })
}

fn check_program(size: u64, limit: u64) -> Result<()> {
    if size <= limit {
        return Ok(());
    }
    Err(Error::invalid_argument(
        "Windows does not start programs of 4 GB and more; split the archive into smaller \
         volumes, or make an ordinary one",
    ))
}

/// Complain if a self-extracting archive is certain to become too large. `bytes` is what
/// it will contain at least.
pub(crate) fn check_program_size(options: &CreateOptions, bytes: u64) -> Result<()> {
    match (&options.stub, options.volume_size) {
        (Some(stub), None) => check_program(stub.size().saturating_add(bytes), LARGEST_PROGRAM),
        (Some(_), Some(volume)) => check_program(volume, LARGEST_PROGRAM),
        (None, _) => Ok(()),
    }
}

fn already_exists(message: &'static str) -> Error {
    Error::new(ErrorCode::AlreadyExists, message)
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.guarded(|output| output.write_some(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.guarded(|output| output.volumes[output.current].open()?.flush())
    }
}

impl Output {
    fn write_some(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Not earlier, because the format may still decide about the names.
        if self.is_empty() && self.volumes[0].stub > 0 && self.names.end_with_chosen() {
            return Err(Error::unsupported_operation(
                "this kind of archive cannot be split and self-extracting at the same time, \
                 because its last volume would get the name of the program",
            )
            .into());
        }
        // Moving on into a volume that exists already (after seeking back).
        while self.current + 1 < self.volumes.len() && self.pos >= self.volumes[self.current].len {
            self.volumes[self.current].close()?;
            self.current += 1;
            self.pos = 0;
            self.volumes[self.current]
                .open()?
                .seek(SeekFrom::Start(0))?;
        }
        let last = self.current + 1 == self.volumes.len();
        let room = if last {
            if self.auto_split && self.volume_remaining() == Some(0) {
                self.volumes[self.current].close()?;
                self.open_volume()?;
            }
            match (self.auto_split, self.volume_remaining()) {
                (true, Some(remaining)) => remaining,
                _ => u64::MAX,
            }
        } else {
            self.volumes[self.current].len - self.pos
        };
        let n = usize::try_from(room).unwrap_or(usize::MAX).min(buf.len());
        let volume = &mut self.volumes[self.current];
        if let Some(limit) = self.largest_file
            && volume.stub + self.pos + n as u64 > limit
        {
            return Err(Capacity::file_too_large(limit).into());
        }
        if volume.stub > 0 {
            check_program(volume.stub + self.pos + n as u64, self.largest_program)?;
        }
        let n = volume.open()?.write(&buf[..n])?;
        self.pos += n as u64;
        volume.len = volume.len.max(self.pos);
        Ok(n)
    }
}

impl Seek for Output {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let len = self.len();
        let target = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => len.checked_add_signed(n),
            SeekFrom::Current(0) => return Ok(self.position()),
            SeekFrom::Current(n) => self.position().checked_add_signed(n),
        }
        .filter(|&t| t <= len)
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "seek outside of the archive")
        })?;
        self.guarded(|output| {
            // The last volume starting at or before the target.
            let next = output.volumes.partition_point(|v| v.start <= target) - 1;
            if next != output.current {
                output.volumes[output.current].close()?;
                output.current = next;
            }
            let volume = &mut output.volumes[output.current];
            output.pos = target - volume.start;
            let physical = volume.stub + output.pos;
            volume.open()?.seek(SeekFrom::Start(physical))?;
            Ok(target)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::numbered_volume_name;

    fn naming() -> VolumeNaming {
        Arc::new(|path, index, _| numbered_volume_name(path, index))
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn nothing_is_visible_before_commit_and_nothing_left_after_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        let mut out = Output::create(&path, None, false, naming()).unwrap();
        out.write_all(b"data").unwrap();
        assert!(!path.exists());
        drop(out);
        assert!(files(dir.path()).is_empty());
    }

    #[test]
    fn what_was_written_last_can_be_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        let size = MIN_VOLUME_SIZE as usize;
        let data: Vec<u8> = (0..3 * size + 5).map(|i| (i / 7) as u8).collect();
        let program: SharedSource = Arc::new(b"program".to_vec());
        for (volumes, stub) in [(None, 0), (Some(0), 0), (None, 7), (Some(7), 7)] {
            for len in [0, 9, size, size + 1, 3 * size, data.len()] {
                let volumes = volumes.map(|more| MIN_VOLUME_SIZE + more);
                let mut out = Output::create(&path, volumes, true, naming()).unwrap();
                if stub > 0 {
                    out.set_stub(&program).unwrap();
                }
                out.write_all(&data).unwrap();
                out.truncate(len as u64).unwrap();
                assert_eq!((out.len(), out.position()), (len as u64, len as u64));
                out.write_all(b"end").unwrap();
                assert!(out.truncate(len as u64 + 4).is_err());
                let written = out.commit().unwrap();
                let content: Vec<u8> = written
                    .iter()
                    .flat_map(|path| std::fs::read(path).unwrap())
                    .collect();
                let expected = [&b"program"[..stub], &data[..len], b"end"].concat();
                assert!(content == expected, "{len} {volumes:?} {stub}");
                assert_eq!(files(dir.path()).len(), written.len());
                for path in written {
                    std::fs::remove_file(path).unwrap();
                }
            }
        }
    }

    #[test]
    fn programs_must_not_become_too_large() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.exe");
        let program: SharedSource = Arc::new(b"program".to_vec());
        let mut out = Output::create(&path, None, false, naming()).unwrap();
        out.largest_program = 20;
        out.set_stub(&program).unwrap();
        out.write_all(&[1; 13]).unwrap();
        let e = Error::from(out.write_all(b"!").unwrap_err());
        assert_eq!(e.code(), ErrorCode::InvalidArgument);
        drop(out);
        assert!(files(dir.path()).is_empty());

        let mut options = CreateOptions {
            stub: Some(program),
            ..CreateOptions::default()
        };
        assert!(check_program_size(&options, 1 << 30).is_ok());
        assert!(check_program_size(&options, 1 << 32).is_err());
        options.volume_size = Some(1 << 30);
        assert!(check_program_size(&options, 1 << 32).is_ok());
    }

    #[test]
    fn single_file_with_back_patching() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        let mut out = Output::create(&path, None, false, naming()).unwrap();
        out.write_all(b"....body").unwrap();
        out.seek(SeekFrom::Start(0)).unwrap();
        out.write_all(b"HEAD").unwrap();
        out.seek(SeekFrom::End(0)).unwrap();
        out.write_all(b"!").unwrap();
        assert_eq!(out.commit().unwrap(), vec![path.clone()]);
        assert_eq!(std::fs::read(path).unwrap(), b"HEADbody!");
        assert_eq!(files(dir.path()), ["a.bin"]);
    }

    #[test]
    fn splitting_and_patching_across_a_volume_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        let size = MIN_VOLUME_SIZE as usize;
        let mut data: Vec<u8> = (0..size * 2 + 100).map(|i| (i % 251) as u8).collect();
        let mut out = Output::create(&path, Some(MIN_VOLUME_SIZE), false, naming()).unwrap();
        out.write_all(&data).unwrap();
        out.seek(SeekFrom::Start(size as u64 - 2)).unwrap();
        out.write_all(b"ABCD").unwrap();
        data[size - 2..size + 2].copy_from_slice(b"ABCD");
        out.seek(SeekFrom::End(0)).unwrap();
        out.write_all(b"tail").unwrap();
        data.extend_from_slice(b"tail");
        let paths = out.commit().unwrap();
        assert_eq!(files(dir.path()), ["a.bin.001", "a.bin.002", "a.bin.003"]);
        let joined: Vec<u8> = paths
            .iter()
            .flat_map(|p| std::fs::read(p).unwrap())
            .collect();
        assert_eq!(joined, data);
        assert_eq!(std::fs::metadata(&paths[0]).unwrap().len(), MIN_VOLUME_SIZE);
    }

    #[test]
    fn a_split_archive_that_fits_into_one_volume_keeps_its_plain_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        let mut out = Output::create(&path, Some(MIN_VOLUME_SIZE), false, naming()).unwrap();
        out.write_all(b"small").unwrap();
        assert_eq!(out.commit().unwrap(), vec![path]);
    }

    #[test]
    fn existing_files_are_only_replaced_on_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"old").unwrap();
        let e = Output::create(&path, None, false, naming()).unwrap_err();
        assert_eq!(e.code(), ErrorCode::AlreadyExists);
        let mut out = Output::create(&path, None, true, naming()).unwrap();
        out.write_all(b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        out.commit().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn new_archives_get_normal_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference");
        std::fs::write(&reference, b"").unwrap();
        let path = dir.path().join("a.bin");
        Output::create(&path, None, false, naming())
            .unwrap()
            .commit()
            .unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode();
        assert_eq!(mode(&path), mode(&reference));
    }

    /// FAT32 cannot store files of 4 GiB, which a compressed archive may turn out
    /// to need only after a long time.
    #[test]
    fn the_file_size_limit_of_the_file_system_is_explained() {
        let dir = tempfile::tempdir().unwrap();
        let mut out = Output::create(dir.path().join("a"), None, false, naming()).unwrap();
        out.largest_file = Some(100);
        out.write_all(&[0; 90]).unwrap();
        let e = Error::from(out.write_all(&[0; 20]).unwrap_err());
        assert_eq!(e.code(), ErrorCode::FileTooLarge);
        assert!(e.message().contains("file system"), "{e}");
        assert_eq!(out.commit().unwrap_err().code(), ErrorCode::FileTooLarge);
    }

    #[test]
    fn what_cannot_fit_is_known_beforehand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        check_room(&path, 1000, None).unwrap();
        let e = check_room(&path, 1 << 40, Some(MIN_VOLUME_SIZE)).unwrap_err();
        assert_eq!(e.code(), ErrorCode::LimitExceeded);
        if Capacity::of(dir.path()).free.is_some() {
            let e = check_room(&path, u64::MAX, None).unwrap_err();
            assert_eq!(e.code(), ErrorCode::DiskFull);
        }
    }

    #[test]
    fn tiny_volumes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Output::create(dir.path().join("a"), Some(10), false, naming()).is_err());
    }
}
