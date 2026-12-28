//! Making files and folders and giving them their names.
//!
//! Everything new is made under a temporary name in the folder it belongs to and
//! gets its real one when it is complete. That name is looked up twice: once to
//! find out whether something is in the way, which may take a decision by the
//! user, and again when it is taken, because a lot can have happened since then.

use std::{
    fs::{File, FileTimes},
    io::{self, Read, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::PoisonError,
};

use super::{
    Conflict, ConflictPolicy, EntryFailure, Resolution,
    home::Place,
    job::{Done, Job, Links, Made},
    sys::{Access, FileId, Found, Kind, links_are_unsupported},
};
use crate::{
    ctx::Ctx,
    entry::{Entry, EntryKind, Metadata},
    error::{Error, ErrorCode, Result, ResultExt},
    fsutil::{self, temp_name},
    sanitize::SafePath,
    time::to_system_time,
};

/// How often to try again if another program keeps taking the names we want.
pub const ATTEMPTS: usize = 20;

/// How something gets its name.
struct Choice {
    name: String,
    replaces: Option<Found>,
    /// Another entry of the archive has the name that this one should have.
    collision: Option<&'static str>,
}

/// A file or link that has its final name.
pub struct Placed {
    place: Place,
    name: String,
    id: FileId,
}

/// Something new under a temporary name. It disappears again unless it gets
/// another one.
struct Draft {
    place: Place,
    name: String,
    id: FileId,
    file: Option<File>,
    /// It is another name of a file that exists already.
    is_hard_link: bool,
    has_name: bool,
}

impl Drop for Draft {
    fn drop(&mut self) {
        self.file = None;
        // If two names of the same file are to be exchanged, nothing happens.
        if !self.has_name || self.is_hard_link {
            let _ = self.place.folder.remove_file(self.name.as_ref());
        }
    }
}

/// One thread's part in a [`Job`].
pub struct Worker<'a> {
    pub job: &'a Job<'a>,
    pub ctx: &'a Ctx,
    buffer: Vec<u8>,
    /// The folder used last and the names that led to it. Usually the next file
    /// is in the same one.
    pub here: Option<(Vec<String>, Place)>,
}

impl<'a> Worker<'a> {
    pub fn new(job: &'a Job<'a>, ctx: &'a Ctx) -> Self {
        Worker {
            job,
            ctx,
            buffer: vec![0; 128 << 10],
            here: None,
        }
    }
}

impl Worker<'_> {
    /// Deal with an entry and note what became of it. Errors that are returned
    /// concern the whole extraction.
    ///
    /// `links` get the data as well, or instead.
    pub fn entry(
        &mut self,
        entry: &Entry,
        data: &mut dyn Read,
        links: Option<&Links>,
    ) -> Result<()> {
        self.ctx.check_cancelled()?;
        self.ctx.start_entry(&entry.path);
        let result = match &entry.meta.kind {
            EntryKind::File => return self.file(entry, data, links),
            EntryKind::Directory => self.make_folder_of(entry),
            EntryKind::Symlink { target } => self.symlink(entry, target),
            EntryKind::Hardlink { .. } | EntryKind::Copy { .. } => Err(no_data()),
            EntryKind::Special => {
                self.ctx.warn(
                    "skipped_special_file",
                    "device nodes, pipes, sockets and marks of deleted files are not extracted",
                    Some(&entry.path),
                );
                Ok(Done::Skipped)
            }
        };
        self.settle(entry, result)
    }

    /// Note what became of an entry.
    pub fn settle(&self, entry: &Entry, result: Result<Done>) -> Result<()> {
        if let Err(e) = &result
            && e.is_fatal()
        {
            return Err(e.clone());
        }
        let mut state = self.job.lock();
        state.settled += 1;
        let report = &mut state.report;
        match &result {
            Ok(Done::File) => report.files += 1,
            Ok(Done::Link) => report.links += 1,
            Ok(Done::Folder) => report.directories += 1,
            Ok(Done::Skipped) => report.skipped += 1,
            Ok(Done::Nothing) => {}
            Err(e) => report.failures.push(EntryFailure::new(entry, e)),
        }
        drop(state);
        self.ctx
            .finish_entry(&entry.path, result.as_ref().map(|_| ()));
        Ok(())
    }

    /// Leave out an entry because there is a later one of the same name.
    pub fn supersede(&self, entry: &Entry) -> Result<()> {
        self.warn_repeated(entry);
        self.settle(entry, Ok(Done::Skipped))
    }

    fn warn_repeated(&self, entry: &Entry) {
        self.ctx.warn(
            "duplicate_entry",
            "the archive contains this name more than once; the last one counts",
            Some(&entry.path),
        );
    }

    /// Write the data of an entry to the first of its names that has a use for
    /// it. The others become links to that file.
    fn file(&mut self, entry: &Entry, data: &mut dyn Read, links: Option<&Links>) -> Result<()> {
        let itself = links.is_none_or(|links| links.and_itself).then_some(entry);
        let others = links.iter().flat_map(|links| &links.entries);
        let mut data = Some(data);
        let mut source = None;
        let mut failure: Option<Error> = None;
        for name in itself.into_iter().chain(others) {
            self.ctx.check_cancelled()?;
            let result = match (&source, &failure) {
                (Some(source), _) => self.attach(name, source),
                (None, Some(e)) => Err(e.clone()),
                (None, None) => match self.write(name, &mut data) {
                    Ok(None) => Ok(Done::Skipped),
                    Ok(Some(placed)) => {
                        source = Some(placed);
                        Ok(Done::File)
                    }
                    Err(e) => {
                        // The data cannot be read again for the next name.
                        failure = data.is_none().then(|| e.clone());
                        Err(e)
                    }
                },
            };
            self.settle(name, result)?;
        }
        if data.is_some() {
            self.ctx.advance(entry.size.unwrap_or(0));
        }
        Ok(())
    }

    fn write(&mut self, entry: &Entry, data: &mut Option<&mut dyn Read>) -> Result<Option<Placed>> {
        self.job.space.check_file(entry.size)?;
        let Some((place, name)) = self.locate(entry)? else {
            return Ok(None);
        };
        let Some(choice) = self.choose(entry, &place, &name)? else {
            return Ok(None);
        };
        match data.take() {
            Some(data) => self.fill(entry, place, &name, choice, data),
            None => Err(no_data()),
        }
    }

    /// Give another name to a file that was written before, or make a copy of it.
    pub fn attach(&mut self, entry: &Entry, source: &Placed) -> Result<Done> {
        let Some((place, name)) = self.locate(entry)? else {
            return Ok(Done::Skipped);
        };
        let Some(choice) = self.choose(entry, &place, &name)? else {
            return Ok(Done::Skipped);
        };
        let is_link = matches!(entry.meta.kind, EntryKind::Hardlink { .. });
        // FAT and some network drives have no hard links.
        if is_link && let Ok(draft) = self.hard_link(&place, source) {
            let placed = self.commit(entry, &name, choice, draft, Done::Link)?;
            return Ok(placed.map_or(Done::Skipped, |_| Done::Link));
        }
        let file = source.place.folder.open_file(source.name.as_ref())?;
        // Not something that has taken its place.
        if FileId::of(&file)? != source.id {
            return Err(no_data());
        }
        let placed = self.fill(entry, place, &name, choice, &mut &file)?;
        Ok(placed.map_or(Done::Skipped, |_| Done::File))
    }

    fn hard_link(&self, place: &Place, source: &Placed) -> io::Result<Draft> {
        let name = temp_name();
        let folder = &place.folder;
        folder.make_hard_link(name.as_ref(), &source.place.folder, source.name.as_ref())?;
        let draft = Draft {
            place: place.clone(),
            id: source.id,
            file: None,
            is_hard_link: true,
            has_name: false,
            name,
        };
        match folder.look(draft.name.as_ref())? {
            Some(found) if found.id == source.id => Ok(draft),
            _ => Err(io::ErrorKind::NotFound.into()),
        }
    }

    /// Make a symbolic link. The target has been checked.
    pub fn make_link(
        &self,
        entry: &Entry,
        place: &Place,
        name: &str,
        target: &str,
        to_folder: bool,
    ) -> Result<Done> {
        let Some(choice) = self.choose(entry, place, name)? else {
            return Ok(Done::Skipped);
        };
        let temporary = temp_name();
        let made = place
            .folder
            .make_link(temporary.as_ref(), target, to_folder)
            .and_then(|()| place.folder.look(temporary.as_ref()));
        let draft = match made {
            Ok(Some(found)) => Draft {
                place: place.clone(),
                name: temporary,
                id: found.id,
                file: None,
                is_hard_link: false,
                has_name: false,
            },
            Ok(None) => return Err(no_data()),
            Err(e) if links_are_unsupported(&e) => {
                self.ctx.warn(
                    "symlink_not_supported",
                    format!("there can be no link to {target:?} here: {e}"),
                    Some(&entry.path),
                );
                return Ok(Done::Skipped);
            }
            Err(e) => return Err(Error::from(e).with_path(self.job.home.show(place, name))),
        };
        let placed = self.commit(entry, name, choice, draft, Done::Link)?;
        Ok(placed.map_or(Done::Skipped, |_| Done::Link))
    }

    /// The file made for an entry, unless something else has replaced it.
    pub fn find_made(&mut self, entry: &Entry) -> Option<Placed> {
        let (id, renamed) = {
            let state = self.job.lock();
            let made = state.made.get(&self.job.hash(&entry.path))?;
            if made.index != entry.index {
                return None;
            }
            (made.id, made.name.clone())
        };
        let path = self.job.names.place_of(entry).ok()??;
        let (name, folders) = path.components().split_last()?;
        let place = self.folder(entry, folders, Access::Usual).ok()?;
        let name = renamed.unwrap_or_else(|| name.clone());
        Some(Placed { place, name, id })
    }

    /// Make a file with this content.
    fn fill(
        &mut self,
        entry: &Entry,
        place: Place,
        name: &str,
        choice: Choice,
        data: &mut dyn Read,
    ) -> Result<Option<Placed>> {
        let shown = self.job.home.show(&place, name);
        let access = match (self.access(entry), &choice.replaces) {
            // The archive does not know better than whoever set them.
            (Access::Usual, Some(old)) if old.kind == Kind::File => {
                Access::Inherited(old.attributes)
            }
            (access, _) => access,
        };
        let temporary = temp_name();
        let file = place
            .folder
            .make_file(temporary.as_ref(), access)
            .at_path(&shown)?;
        let mut draft = Draft {
            id: FileId::of(&file)?,
            place,
            name: temporary,
            file: None,
            is_hard_link: false,
            has_name: false,
        };
        #[cfg(windows)]
        if self.job.options.deny_execute {
            draft
                .place
                .folder
                .restrict_draft(draft.name.as_ref(), draft.id)
                .at_path(&shown)?;
        }
        self.mark(&draft.place, &draft.name, &file);

        let (bytes, result) = self.copy(data, &file, &shown);
        let damage = match result {
            Ok(()) => None,
            Err(e) if self.job.options.keep_broken && bytes > 0 && is_damage(&e) => Some(e),
            Err(e) => return Err(e),
        };
        self.job.space.check_written(&file).at_path(&shown)?;
        if let Err(e) = access
            .finish(&file, false)
            .and_then(|()| match self.times(&entry.meta) {
                Some(times) => file.set_times(times),
                None => Ok(()),
            })
        {
            self.warn_metadata(entry, &e);
        }
        if self.job.options.sync_files {
            fsutil::sync(&file).at_path(&shown)?;
        }
        draft.file = Some(file);
        let done = damage.as_ref().map_or(Done::File, |_| Done::Nothing);
        let placed = self.commit(entry, name, choice, draft, done)?;
        match damage {
            Some(e) => Err(e),
            None => {
                if placed.is_some() {
                    self.job.lock().report.bytes += bytes;
                }
                Ok(placed)
            }
        }
    }

    fn copy(&mut self, data: &mut dyn Read, mut file: &File, shown: &Path) -> (u64, Result<()>) {
        let mut written = 0;
        let mut copy = || {
            loop {
                self.ctx.check_cancelled()?;
                let read = AssertUnwindSafe(|| data.read(&mut self.buffer));
                let count = match catch_unwind(read) {
                    Ok(Ok(count)) => count,
                    Ok(Err(e)) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Ok(Err(e)) => return Err(e.into()),
                    Err(_) => return Err(Error::internal("the decoder broke down")),
                };
                let piece = &self.buffer[..count];
                if piece.is_empty() {
                    return Ok(());
                }
                self.job.meter.add(count as u64, self.ctx.limits())?;
                if self.job.meter.is_surprising() {
                    self.job.space.check(self.job.meter.produced())?;
                }
                file.write_all(piece).at_path(shown)?;
                written += count as u64;
                self.ctx.advance(count as u64);
            }
        };
        let result = copy();
        (written, result)
    }

    /// Mark something new as downloaded before anybody can open it.
    pub fn mark(&self, place: &Place, name: &str, file: &File) {
        let Some(origin) = &self.job.origin else {
            return;
        };
        if let Err(e) = place.folder.mark(name.as_ref(), file, origin) {
            // The same would happen with all others.
            let mut state = self.job.lock();
            let first = !std::mem::replace(&mut state.origin_failed, true);
            drop(state);
            if first {
                self.ctx.warn("origin_not_marked", e.to_string(), None);
            }
        }
    }

    pub fn access(&self, entry: &Entry) -> Access {
        let options = self.job.options;
        let stored = if cfg!(windows) {
            entry.meta.dos_attributes
        } else {
            entry.meta.unix_mode
        };
        match stored.filter(|_| options.restore_permissions) {
            Some(bits) if options.exact_permissions => Access::Exact(bits),
            Some(bits) => Access::Stored(bits),
            None => Access::Usual,
        }
    }

    pub fn times(&self, meta: &Metadata) -> Option<FileTimes> {
        meta.modified
            .filter(|_| self.job.options.restore_times)
            .map(|_| file_times(meta))
    }

    fn warn_metadata(&self, entry: &Entry, error: &io::Error) {
        self.ctx.warn(
            "metadata_not_restored",
            error.to_string(),
            Some(&entry.path),
        );
    }

    /// The clean name of an entry. `None` if nothing remains of it.
    pub fn clean(&self, entry: &Entry) -> Result<Option<SafePath>> {
        let Some(path) = self.job.names.place_of(entry)? else {
            return Ok(None);
        };
        self.job.home.check_length(path.components())?;
        if path.changed() {
            self.ctx.warn(
                "renamed_unsafe_name",
                format!("extracted as {:?}", path.components().join("/")),
                Some(&entry.path),
            );
        }
        Ok(Some(path))
    }

    /// The folder for an entry, and the name it should have there.
    pub fn locate(&mut self, entry: &Entry) -> Result<Option<(Place, String)>> {
        let Some(path) = self.clean(entry)? else {
            return Ok(None);
        };
        let Some((name, folders)) = path.components().split_last() else {
            return Ok(None);
        };
        let place = self.folder(entry, folders, Access::Usual)?;
        Ok(Some((place, name.clone())))
    }

    /// Decide under which name something new appears, and what happens to what
    /// is there. `None` if the user prefers the existing file.
    fn choose(&self, entry: &Entry, place: &Place, wanted: &str) -> Result<Option<Choice>> {
        let mut name = wanted.to_owned();
        let mut earlier = None;
        if let Some(made) = self.job.lock().made.get(&self.job.hash(&entry.path)) {
            earlier = Some(made.id);
            name = made.name.clone().unwrap_or(name);
        }
        let shown = self.job.home.show(place, &name);
        let Some(found) = place.folder.look(name.as_ref()).at_path(&shown)? else {
            return Ok(Some(Choice {
                name,
                replaces: None,
                collision: None,
            }));
        };
        // The name is repeated. The last one counts, as in a tar file that was
        // appended to.
        if earlier == Some(found.id) {
            return Ok(Some(Choice {
                name,
                replaces: Some(found),
                collision: None,
            }));
        }
        let ours = self.job.lock().ours.get(&found.id).copied();
        let mut collision = None;
        if let Some(actual) = ours {
            // The disk may see no difference between "a.txt" and "A.TXT".
            collision = Some(if actual == self.job.hash(wanted) {
                "renamed_duplicate"
            } else {
                "case_collision"
            });
        } else {
            match self.resolve(entry, &found, &shown)? {
                Resolution::Rename => {}
                Resolution::Skip => return Ok(None),
                Resolution::Cancel => return Err(Error::cancelled()),
                // An archive may well contain a file with its own name. Whoever wants to
                // replace files does not mean the one that all others still come from.
                Resolution::Overwrite if self.job.archive.contains(&found.id) => {
                    collision = Some("renamed_duplicate");
                }
                Resolution::Overwrite => {
                    return Ok(Some(Choice {
                        name,
                        replaces: Some(found),
                        collision: None,
                    }));
                }
            }
        }
        let name = self.job.lock().free_name(place, wanted, false);
        Ok(Some(Choice {
            name: name.at_path(shown)?,
            replaces: None,
            collision,
        }))
    }

    /// Ask the rules, or the user, about something that was there before.
    fn resolve(&self, entry: &Entry, found: &Found, shown: &Path) -> Result<Resolution> {
        let policy = &self.job.options.conflicts;
        if found.kind == Kind::Folder && !matches!(policy, ConflictPolicy::Rename) {
            return Err(
                Error::new(ErrorCode::AlreadyExists, "a folder with this name exists")
                    .with_path(shown),
            );
        }
        Ok(match policy {
            ConflictPolicy::Overwrite => Resolution::Overwrite,
            ConflictPolicy::Skip => Resolution::Skip,
            ConflictPolicy::Rename => Resolution::Rename,
            ConflictPolicy::OverwriteOlder => match (entry.meta.modified, found.modified) {
                (Some(new), Some(old)) if new > old => Resolution::Overwrite,
                _ => Resolution::Skip,
            },
            ConflictPolicy::Fail => {
                return Err(
                    Error::new(ErrorCode::AlreadyExists, "the file already exists")
                        .with_path(shown),
                );
            }
            ConflictPolicy::Ask(resolver) => {
                let _turn = self
                    .job
                    .question
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                // The answer to the previous question may have been to stop.
                self.ctx.check_cancelled()?;
                let resolution = resolver.resolve(&Conflict {
                    existing: shown,
                    existing_size: (found.kind == Kind::File).then_some(found.size),
                    existing_modified: found.modified,
                    entry,
                });
                if resolution == Resolution::Cancel {
                    self.job.stop(Error::cancelled(), self.ctx);
                }
                resolution
            }
        })
    }

    /// Give a draft its name. `None` if the user does not want that after all.
    fn commit(
        &self,
        entry: &Entry,
        wanted: &str,
        choice: Choice,
        mut draft: Draft,
        done: Done,
    ) -> Result<Option<Placed>> {
        let mut choice = choice;
        for _ in 0..ATTEMPTS {
            let shown = self.job.home.show(&draft.place, &choice.name);
            if self.rename(&mut draft, &choice).at_path(shown)? {
                return Ok(Some(self.record(entry, wanted, choice, &draft, done)));
            }
            // Somebody else has taken the name, or changed what had it.
            match self.choose(entry, &draft.place, wanted)? {
                Some(other) => choice = other,
                None => return Ok(None),
            }
        }
        Err(
            Error::new(ErrorCode::AlreadyExists, "the file already exists")
                .with_path(self.job.home.show(&draft.place, wanted)),
        )
    }

    /// `false` if the decision is out of date.
    fn rename(&self, draft: &mut Draft, choice: &Choice) -> io::Result<bool> {
        let folder = &draft.place.folder;
        let (from, to) = (draft.name.as_ref(), choice.name.as_ref());
        let name = self.job.hash(&choice.name);
        let mut state = self.job.lock();
        // Other threads have to know whose it is from the first moment.
        let is_new = !draft.is_hard_link;
        if is_new {
            state.ours.insert(draft.id, name);
        }
        let result = match &choice.replaces {
            None => {
                drop(state);
                folder.take(to, folder, from)
            }
            // Nobody else may do this while we make sure that it still is the
            // file which the decision was about.
            Some(old) => {
                let result = match folder.look(to) {
                    Ok(Some(now)) if now.id == old.id => folder.replace(to, folder, from),
                    Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
                    Err(e) => Err(e),
                };
                drop(state);
                result
            }
        };
        if let Err(e) = result {
            if is_new {
                self.job.lock().ours.remove(&draft.id);
            }
            let is_taken = e.kind() == io::ErrorKind::AlreadyExists
                || choice.replaces.is_none() && folder.look(to)?.is_some();
            return if is_taken { Ok(false) } else { Err(e) };
        }
        draft.has_name = true;
        // On FAT the identity depends on the name.
        if let Some(file) = &draft.file {
            let id = FileId::of(file)?;
            if id != draft.id {
                let mut state = self.job.lock();
                state.ours.remove(&draft.id);
                state.ours.insert(id, name);
                draft.id = id;
            }
        }
        Ok(true)
    }

    fn record(
        &self,
        entry: &Entry,
        wanted: &str,
        choice: Choice,
        draft: &Draft,
        done: Done,
    ) -> Placed {
        let made = Made {
            index: entry.index,
            id: draft.id,
            name: (choice.name != wanted).then(|| choice.name.clone()),
            done,
        };
        let mut state = self.job.lock();
        if draft.place.path.as_os_str().is_empty() {
            state.roots.insert(choice.name.clone().into());
        }
        let earlier = state.made.insert(self.job.hash(&entry.path), made);
        let limit = self.job.options.written_limit;
        if limit > 0 {
            if let Some(previous) = &earlier {
                state.written.remove(&previous.index);
            }
            // Keep the first entries in archive order even when several
            // threads finish out of order. Never hold drafts, links or failures.
            if done == Done::File
                && (state.written.len() < limit
                    || state
                        .written
                        .last_key_value()
                        .is_some_and(|(&last, _)| entry.index < last))
            {
                let path = draft.place.path.join(&choice.name);
                if path.as_os_str().len() <= 4096 {
                    state.written.insert(entry.index, path);
                    if state.written.len() > limit {
                        state.written.pop_last();
                    }
                }
            }
        }
        let count = match earlier.map(|earlier| earlier.done) {
            Some(Done::File) => Some(&mut state.report.files),
            Some(Done::Link) => Some(&mut state.report.links),
            _ => None,
        };
        let is_repeated = count.is_some();
        if let Some(count) = count {
            *count = count.saturating_sub(1);
            state.report.skipped += 1;
        }
        drop(state);
        if is_repeated {
            self.warn_repeated(entry);
        }
        if let Some(code) = choice.collision {
            self.warn_collision(entry, code);
        }
        Placed {
            place: draft.place.clone(),
            name: choice.name,
            id: draft.id,
        }
    }

    pub fn warn_collision(&self, entry: &Entry, code: &'static str) {
        let message = match code {
            "case_collision" => "another entry differs only in upper and lower case",
            _ => "a file with the same name has to stay, so this one was given a number",
        };
        self.ctx.warn(code, message, Some(&entry.path));
    }
}

/// Errors after which a part of the data is still of use.
fn is_damage(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::ChecksumMismatch | ErrorCode::Truncated | ErrorCode::Corrupt
    )
}

pub fn no_data() -> Error {
    Error::new(
        ErrorCode::NotFound,
        "the file this entry refers to was not extracted",
    )
}

fn file_times(meta: &Metadata) -> FileTimes {
    let mut times = FileTimes::new();
    if let Some(modified) = meta.modified.and_then(to_system_time) {
        times = times.set_modified(modified);
    }
    if let Some(accessed) = meta.accessed.or(meta.modified).and_then(to_system_time) {
        times = times.set_accessed(accessed);
    }
    #[cfg(windows)]
    if let Some(created) = meta.created.and_then(to_system_time) {
        use std::os::windows::fs::FileTimesExt;
        return times.set_created(created);
    }
    #[cfg(target_os = "macos")]
    if let Some(created) = meta.created.and_then(to_system_time) {
        use std::os::macos::fs::FileTimesExt;
        return times.set_created(created);
    }
    times
}
