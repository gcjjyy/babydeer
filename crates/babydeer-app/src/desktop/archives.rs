//! The archives that are open in windows.

use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use babydeer_core::{Archive, Entry, Error, ErrorCode, Result};
use serde::Serialize;

use super::{locked, media::Pictures};
use crate::{
    App, OpenArchive,
    contents::{ArchiveDetails, Contents, FolderNode, Found, Row, SearchRequest},
    jobs::{self, Access, Ask, Control},
    settings::Settings,
};

/// How the window sees an archive it has opened.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArchiveView {
    /// Identifies it in all other calls. No two archives of a process have the same.
    pub id: u64,
    #[serde(flatten)]
    pub details: ArchiveDetails,
}

/// An archive that is open in a window.
pub(super) struct Loaded {
    pub view: ArchiveView,
    /// The encoding of the names, if it was chosen by the user.
    pub encoding: Option<String>,
    pub pictures: Pictures,
    contents: Contents,
    handle: Mutex<Handle>,
    /// Number of jobs that are changing the file.
    lent: AtomicUsize,
}

enum Handle {
    Ready(Archive),
    /// The file is closed, since some systems do not replace files that are open.
    /// What is known about the entries stays.
    Closed(Vec<Entry>),
}

impl Handle {
    fn entries(&self) -> &[Entry] {
        match self {
            Handle::Ready(archive) => archive.entries(),
            Handle::Closed(entries) => entries,
        }
    }
}

impl Loaded {
    pub fn path(&self) -> &Path {
        &self.view.details.path
    }

    fn handle(&self) -> MutexGuard<'_, Handle> {
        locked(&self.handle)
    }

    pub fn rows(&self, folder: &str) -> Result<Vec<Row>> {
        let rows = self.contents.rows(self.handle().entries(), folder);
        rows.ok_or_else(|| {
            let message = "there is no such folder in the archive";
            Error::new(ErrorCode::NotFound, message).with_entry(folder)
        })
    }

    pub fn folders(&self, folder: &str) -> Vec<FolderNode> {
        self.contents.folders(folder)
    }

    pub fn search(&self, request: &SearchRequest, limit: usize) -> Found {
        let handle = self.handle();
        self.contents.search(handle.entries(), request, limit)
    }

    /// A file by its path. If there are several of the same name, the last one counts.
    pub fn file(&self, path: &str) -> Option<Entry> {
        let handle = self.handle();
        self.contents.file(handle.entries(), path).cloned()
    }

    pub fn entries<T>(&self, look: impl FnOnce(&[Entry]) -> T) -> T {
        look(self.handle().entries())
    }

    /// How jobs get into it.
    pub fn access(&self, settings: &Settings) -> Access {
        Access {
            use_saved: settings.use_saved_passwords,
            encoding: self.encoding.clone(),
            ..Access::default()
        }
    }

    /// Read from the archive. Nobody else can do so in the meantime, not even list it,
    /// so this must not take long.
    pub fn read<T>(
        &self,
        app: &App,
        control: &Control,
        read: impl FnOnce(&mut Archive) -> Result<T>,
    ) -> Result<T> {
        let mut handle = self.handle();
        if let Handle::Closed(entries) = &*handle {
            if self.lent.load(Ordering::SeqCst) > 0 {
                let message = "the archive is being changed";
                return Err(Error::new(ErrorCode::Io, message).with_path(self.path()));
            }
            let access = Access {
                ask: Ask::Never,
                ..self.access(&app.settings().0)
            };
            let archive = jobs::open(app, self.path(), &access, control)?.archive;
            if archive.entries() != entries.as_slice() {
                let message = "the archive has changed since it was opened";
                return Err(Error::new(ErrorCode::NotFound, message).with_path(self.path()));
            }
            *handle = Handle::Ready(archive);
        }
        match &mut *handle {
            Handle::Ready(archive) => read(archive),
            Handle::Closed(_) => Err(Error::internal("the archive is not open")),
        }
    }

    /// Let go of the file. The next one who needs it opens it again.
    pub fn close_file(&self) {
        let mut handle = self.handle();
        if let Handle::Ready(archive) = &*handle {
            let entries = archive.entries().to_vec();
            *handle = Handle::Closed(entries);
        }
    }
}

/// All archives that are open in the windows of this process.
#[derive(Default)]
pub(super) struct Archives {
    open: Mutex<HashMap<u64, Arc<Loaded>>>,
    last: AtomicU64,
}

impl Archives {
    fn open(&self) -> MutexGuard<'_, HashMap<u64, Arc<Loaded>>> {
        locked(&self.open)
    }

    pub fn add(&self, opened: OpenArchive, encoding: Option<String>) -> Arc<Loaded> {
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let loaded = Arc::new(Loaded {
            view: ArchiveView {
                id,
                details: opened.details,
            },
            encoding,
            pictures: Pictures::default(),
            contents: opened.contents,
            handle: Mutex::new(Handle::Ready(opened.archive)),
            lent: AtomicUsize::new(0),
        });
        self.open().insert(id, Arc::clone(&loaded));
        loaded
    }

    pub fn get(&self, id: u64) -> Result<Arc<Loaded>> {
        let found = self.open().get(&id).cloned();
        found.ok_or_else(|| Error::invalid_argument(format!("archive {id} is not open")))
    }

    /// Any one that was opened from this path.
    pub fn at(&self, path: &Path) -> Option<Arc<Loaded>> {
        let open = self.open();
        let mut same = open.values().filter(|loaded| loaded.path() == path);
        same.next().cloned()
    }

    pub fn remove(&self, id: u64) {
        let removed = self.open().remove(&id);
        if let Some(loaded) = removed {
            loaded.pictures.clear();
        }
    }

    /// The windows let go of a file, so that a job can change it. They get it back when
    /// the result is dropped.
    pub fn lend(&self, path: &Path) -> Lent {
        let open = self.open();
        let same = open.values().filter(|loaded| loaded.path() == path);
        let same: Vec<_> = same.cloned().collect();
        drop(open);
        for loaded in &same {
            loaded.lent.fetch_add(1, Ordering::SeqCst);
            loaded.close_file();
        }
        Lent(same)
    }
}

pub(super) struct Lent(Vec<Arc<Loaded>>);

impl Drop for Lent {
    fn drop(&mut self) {
        for loaded in &self.0 {
            loaded.lent.fetch_sub(1, Ordering::SeqCst);
        }
    }
}
