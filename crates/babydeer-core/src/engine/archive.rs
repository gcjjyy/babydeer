use std::{
    borrow::Cow,
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::Patterns;
use crate::{
    ctx::{Ctx, OutputMeter},
    entry::{ArchiveInfo, Entry},
    error::{Error, ErrorCode, Result, ResultExt},
    folders::Folders,
    format::FormatInfo,
    origin::OriginMark,
    password::Passwords,
    reader::{ArchiveReader, EntrySink, Flow, MeteredReader, Selection, classify},
    stamp::Stamp,
};

/// An opened archive.
#[derive(Debug)]
pub struct Archive {
    pub(crate) reader: Box<dyn ArchiveReader>,
    pub(super) format: &'static FormatInfo,
    pub(super) path: Option<PathBuf>,
    /// State of the file when it was opened.
    pub(crate) stamp: Option<Stamp>,
    pub(super) stem: String,
    pub(super) packed_size: u64,
    pub(super) origin: Option<OriginMark>,
    pub(super) volumes: Vec<PathBuf>,
    pub(super) sfx_offset: u64,
    pub(crate) passwords: Arc<Passwords>,
}

impl Archive {
    pub fn format(&self) -> &'static FormatInfo {
        self.format
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Archive name without extensions; the default folder to extract to.
    pub fn stem(&self) -> &str {
        &self.stem
    }

    /// The mark of a downloaded archive. Whatever is made from its content should
    /// have it as well.
    pub fn origin(&self) -> Option<&OriginMark> {
        self.origin.as_ref()
    }

    /// Size of all volumes together.
    pub fn packed_size(&self) -> u64 {
        self.packed_size
    }

    pub fn info(&self) -> ArchiveInfo {
        let mut info = self.reader.info().clone();
        if info.format.is_empty() {
            info.format = self.format.id.to_owned();
        }
        if info.volumes.is_empty() {
            info.volumes.clone_from(&self.volumes);
        }
        if info.sfx_offset == 0 {
            info.sfx_offset = self.sfx_offset;
        }
        info
    }

    pub fn entries(&self) -> &[Entry] {
        self.reader.entries()
    }

    /// Complete `entries` if listing was deferred.
    pub fn list(&mut self, ctx: &Ctx) -> Result<()> {
        if !self.reader.is_listed() {
            ctx.begin(None, None, Some(self.packed_size));
            self.reader.list(ctx).map_err(classify)?;
            ctx.limits().check_entries(self.entries().len() as u64)?;
        }
        Ok(())
    }

    pub fn reader(&mut self) -> &mut dyn ArchiveReader {
        &mut *self.reader
    }

    /// Unpacked size of the selected entries, `None` if any is unknown.
    pub fn unpacked_size(&self, selection: &Selection) -> Option<u64> {
        self.entries()
            .iter()
            .filter(|e| e.is_file() && selection.contains(e.index))
            .try_fold(0u64, |sum, e| Some(sum.saturating_add(e.size?)))
    }

    /// Read entries directly. Hard links have no data of their own, see
    /// [`link_targets`](Self::link_targets), and the limits are up to the sink:
    /// [`MeteredReader`] checks them.
    pub fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        self.passwords.begin_operation();
        let result = self.reader.read_entries(selection, ctx, sink);
        result.map_err(classify)
    }

    /// Unpack one entry into memory, at most `limit` bytes. The flag tells
    /// whether the entry was cut off.
    pub fn read_to_vec(&mut self, index: usize, limit: u64, ctx: &Ctx) -> Result<(Vec<u8>, bool)> {
        self.list(ctx)?;
        // A hard link is viewed through the entry holding its data.
        let index = self.link_targets().get(&index).copied().unwrap_or(index);
        let meter = OutputMeter::new(self.packed_size);
        let mut result = None;
        self.read_entries(
            &Selection::from_iter([index]),
            ctx,
            &mut |entry: &Entry, data: &mut dyn Read| {
                let mut out = Vec::new();
                MeteredReader::new(data, &meter, ctx)
                    .take(limit.saturating_add(1))
                    .read_to_end(&mut out)
                    .at_entry(&*entry.path)?;
                let truncated = out.len() as u64 > limit;
                out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
                result = Some((out, truncated));
                Ok(Flow::Stop)
            },
        )?;
        result.ok_or_else(|| no_such_entry(index))
    }

    /// For every hard link and copy the entry that holds its data, following
    /// chains.
    ///
    /// Names may repeat: the closest earlier entry is meant (tar), or the
    /// first later one (cpio stores the data with the last link). Links need not
    /// write them exactly like the entry: `/a//b` is `a/b` as well.
    pub fn link_targets(&self) -> HashMap<usize, usize> {
        use HashMap;
        let target_of = |i: usize| self.entries()[i].meta.kind.data_source();
        let links: Vec<usize> = (0..self.entries().len())
            .filter(|&i| target_of(i).is_some())
            .collect();
        let mut by_name: HashMap<Cow<'_, str>, Vec<usize>> = links
            .iter()
            .filter_map(|&i| Some((plain(target_of(i)?), Vec::new())))
            .collect();
        if by_name.is_empty() {
            return HashMap::new();
        }
        for entry in self.entries() {
            if let Some(list) = by_name.get_mut(&*plain(&entry.path)) {
                list.push(entry.index);
            }
        }
        let step = |i: usize| {
            let list = by_name.get(&*plain(target_of(i)?))?;
            let at = list.partition_point(|&c| c < i);
            let later = list[at..].iter().find(|&&c| c != i);
            at.checked_sub(1).map(|a| list[a]).or(later.copied())
        };
        links
            .iter()
            .filter_map(|&link| {
                let mut at = link;
                // Hostile archives contain circles.
                for _ in 0..32 {
                    at = step(at)?;
                    if self.entries()[at].is_file() {
                        return Some((link, at));
                    }
                }
                None
            })
            .collect()
    }

    /// Indices of all entries matching one of the patterns.
    pub fn select(&self, patterns: &Patterns) -> Selection {
        self.entries()
            .iter()
            .filter(|e| patterns.matches(&e.path))
            .map(|e| e.index)
            .collect()
    }

    /// Extend a selection so that choosing a folder includes its content.
    pub fn with_children(&self, selection: &Selection) -> Selection {
        let Selection::Indices(indices) = selection else {
            return Selection::All;
        };
        let selected = indices.iter().filter_map(|&i| self.entries().get(i));
        let folders = selected.filter(|e| e.is_dir()).map(|e| (&e.path, ()));
        let folders = Folders::new(folders);
        self.entries()
            .iter()
            .filter(|e| indices.contains(&e.index) || folders.around(&e.path).is_some())
            .map(|e| e.index)
            .collect()
    }
}

/// A name without anything that has no meaning in it.
fn plain(name: &str) -> Cow<'_, str> {
    let has_meaning = |part: &&str| !matches!(*part, "" | ".");
    if name.split('/').all(|part| has_meaning(&part)) {
        return Cow::Borrowed(name);
    }
    let parts: Vec<&str> = name.split('/').filter(has_meaning).collect();
    Cow::Owned(parts.join("/"))
}

pub(crate) fn no_such_entry(index: usize) -> Error {
    Error::new(
        ErrorCode::NotFound,
        format!("there is no entry number {index}"),
    )
}
