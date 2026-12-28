//! The reader of all formats whose members are packed one by one.

use std::{io::Read, sync::Arc};

use babydeer_core::{
    ctx::Ctx,
    entry::{ArchiveInfo, Entry},
    error::Result,
    reader::{ArchiveReader, EntrySink, Flow, Selection, deliver},
};

/// Knows how to get at the content of the members of an opened archive.
pub(crate) trait Members: Send + Sync + 'static {
    /// The content of an entry, whose errors are reported for this entry only.
    fn open<'a>(&'a self, entry: &Entry, ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>>;
}

struct Shared<M> {
    info: ArchiveInfo,
    entries: Vec<Entry>,
    members: M,
}

pub(crate) struct MemberReader<M>(Arc<Shared<M>>);

impl<M: Members> MemberReader<M> {
    pub fn new(info: ArchiveInfo, entries: Vec<Entry>, members: M) -> Self {
        MemberReader(Arc::new(Shared {
            info,
            entries,
            members,
        }))
    }
}

impl<M: Members> ArchiveReader for MemberReader<M> {
    fn info(&self) -> &ArchiveInfo {
        &self.0.info
    }

    fn entries(&self) -> &[Entry] {
        &self.0.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        for entry in &self.0.entries {
            if !selection.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            let data = if entry.is_file() {
                self.0.members.open(entry, ctx)
            } else {
                Ok(Box::new(std::io::empty()) as Box<dyn Read>)
            };
            if deliver(sink, entry, data)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(MemberReader(Arc::clone(&self.0))))
    }
}
