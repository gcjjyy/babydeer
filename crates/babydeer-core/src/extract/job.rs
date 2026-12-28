//! What all threads that work on an extraction have in common.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::FileTimes,
    hash::{BuildHasher, RandomState},
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
};

use super::{
    ExtractOptions, ExtractReport,
    home::{Home, Place, no_free_name},
    names::Names,
    place::Worker,
    space::Space,
    sys::{Access, FileId, Folder},
};
use crate::{
    ctx::{Ctx, OutputMeter},
    entry::Entry,
    error::{Error, Result},
    origin::OriginMark,
    sanitize::{Platform, numbered},
};

/// One extraction: its rules and what it has done so far. Shared by all threads
/// that work on it.
pub struct Job<'a> {
    pub options: &'a ExtractOptions,
    pub names: Names,
    pub home: Home,
    pub origin: Option<OriginMark>,
    /// The files of the archive itself.
    pub archive: Vec<FileId>,
    pub meter: OutputMeter,
    pub space: Space,
    hasher: RandomState,
    /// Held while the user thinks about a question. There is only one at a time.
    pub question: Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
pub struct State {
    pub report: ExtractReport,
    /// How many entries the report has something to say about.
    pub settled: u64,
    /// Names of new files and folders at the top.
    pub roots: BTreeSet<PathBuf>,
    /// Relative to the final destination. Staging may still change this root.
    pub written: BTreeMap<usize, PathBuf>,
    /// Everything made so far, with a hash of its name on the disk.
    pub ours: HashMap<FileId, u64>,
    /// What was made for which entry, by a hash of the name in the archive.
    pub made: HashMap<u64, Made>,
    /// Folders made so far, by their path below the destination.
    pub folders: BTreeMap<PathBuf, MadeFolder>,
    /// Folders that could not have their name because of a file: the folder they
    /// are in, the name, and the one they have instead.
    pub renamed_folders: HashMap<(FileId, String), String>,
    /// Highest number that was given to a name in a folder. Without it, giving
    /// numbers to many files of the same name would take forever.
    numbers: HashMap<(FileId, String), u32>,
    pub origin_failed: bool,
}

/// The file or link made for an entry.
pub struct Made {
    pub index: usize,
    pub id: FileId,
    /// Its name, if it is not the one it should have had.
    pub name: Option<String>,
    pub done: Done,
}

pub struct MadeFolder {
    pub id: FileId,
    /// How many entries stand for this folder. It may also exist only because
    /// something is in it.
    pub entries: u64,
    pub access: Access,
    pub times: Option<FileTimes>,
}

/// What has been done about an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    File,
    Link,
    Folder,
    Skipped,
    /// A folder of which nothing remains but the destination itself, or whose
    /// failure has been counted.
    Nothing,
}

/// Hard links that get the data of an entry.
#[derive(Debug)]
pub struct Links {
    pub entries: Vec<Entry>,
    /// Whether the entry with the data is wanted itself.
    pub and_itself: bool,
}

impl<'a> Job<'a> {
    pub fn new(
        options: &'a ExtractOptions,
        names: Names,
        home: Home,
        origin: Option<OriginMark>,
        archive: Vec<FileId>,
        meter: OutputMeter,
    ) -> Self {
        Job {
            options,
            names,
            space: Space::of(&home.real),
            home,
            origin,
            archive,
            meter,
            hasher: RandomState::new(),
            question: Mutex::default(),
            state: Mutex::default(),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn into_state(self) -> State {
        let state = self.state.into_inner();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    pub fn hash(&self, name: &str) -> u64 {
        self.hasher.hash_one(name)
    }

    /// Note an error that ends the extraction. After a fatal one, the other
    /// threads stop as well.
    pub fn stop(&self, error: Error, ctx: &Ctx) {
        let is_fatal = error.is_fatal();
        self.lock().report.stopped_by.get_or_insert(error);
        if is_fatal {
            ctx.stop();
        }
    }

    pub fn worker(&'a self, ctx: &'a Ctx) -> Worker<'a> {
        Worker::new(self, ctx)
    }

    /// What a folder of this name is really called.
    pub fn name_of_folder(&self, parent: &Folder, name: String) -> String {
        let key = (parent.id(), name);
        let other = self.lock().renamed_folders.get(&key).cloned();
        other.unwrap_or(key.1)
    }
}

impl State {
    /// `name (2)` or the next one that is not in use.
    pub fn free_name(&mut self, place: &Place, name: &str, is_folder: bool) -> Result<String> {
        let key = (place.folder.id(), name.to_owned());
        let last = self.numbers.get(&key).copied().unwrap_or(1);
        for number in last.saturating_add(1)..last.saturating_add(10_000) {
            let candidate = numbered(name, number, is_folder, Platform::current());
            if place.folder.look(candidate.as_ref())?.is_none() {
                self.numbers.insert(key, number);
                return Ok(candidate);
            }
        }
        Err(no_free_name(name.as_ref()))
    }
}
