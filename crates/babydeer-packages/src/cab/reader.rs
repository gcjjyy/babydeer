//! Reading cabinets.

use std::{io::Read, sync::Arc};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Metadata, Result,
    charset::{CodePage, NameDecoder},
    format::{Input, OpenOptions},
    reader::{ArchiveReader, EntrySink, Selection, deliver},
    time::from_dos,
};

use super::set::{File, Set};

/// The attributes that mean the same as in Windows.
const DOS_ATTRIBUTES: u16 = 0x27;
const IS_UTF8: u16 = 0x80;

struct Archive {
    set: Set,
    info: ArchiveInfo,
    entries: Vec<Entry>,
}

/// An opened cabinet with the others of its set.
pub(super) struct CabReader(Arc<Archive>);

impl CabReader {
    pub fn open(input: &Input, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let set = Set::from_input(input, options, ctx)?;
        if let Some(error) = &set.missing {
            ctx.warn("missing_volume", error.message(), None);
        }
        let mut info = ArchiveInfo {
            format: "cab".to_owned(),
            volumes: set.paths.iter().flatten().cloned().collect(),
            damaged: set.damaged,
            ..ArchiveInfo::default()
        };
        let entries = entries(&set, &mut info, options);
        info.solid = set
            .files
            .windows(2)
            .any(|pair| pair[0].folder == pair[1].folder && !set.is_stored(&pair[0]));
        Ok(CabReader(Arc::new(Archive { set, info, entries })))
    }
}

fn entries(set: &Set, info: &mut ArchiveInfo, options: &OpenOptions) -> Vec<Entry> {
    let unknown = set.files.iter().filter(|file| known(file).is_none());
    let unknown: Vec<&[u8]> = unknown.map(|file| &file.name[..]).collect();
    let decoder = NameDecoder::new(
        unknown.iter().copied(),
        options.encoding,
        options.locale.as_deref(),
    );
    if unknown.iter().any(|name| !name.is_ascii()) && decoder.code_page() != CodePage::UTF_8 {
        info.name_encoding = Some(decoder.code_page().label());
    }
    let entry = |(index, file): (usize, &File)| {
        let text = known(file);
        Entry {
            index,
            path: match text {
                Some(name) => name.replace('\\', "/"),
                None => decoder.decode_windows_path(&file.name),
            },
            meta: Metadata {
                kind: EntryKind::File,
                modified: from_dos(file.date, file.time),
                dos_attributes: Some((file.attributes & DOS_ATTRIBUTES).into()),
                ..Metadata::default()
            },
            size: Some(file.size),
            packed_size: set.is_stored(file).then_some(file.size),
            method: Some(set.method(file)),
            raw_path: (text.is_none() && !file.name.is_ascii()).then(|| file.name.clone()),
            ..Entry::default()
        }
    };
    set.files.iter().enumerate().map(entry).collect()
}

/// The name of a file that is marked as Unicode.
fn known(file: &File) -> Option<&str> {
    match file.attributes & IS_UTF8 != 0 {
        true => std::str::from_utf8(&file.name).ok(),
        false => None,
    }
}

impl ArchiveReader for CabReader {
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
        let entries = &self.0.entries;
        let wanted = match selection {
            Selection::All => (0..entries.len()).collect(),
            Selection::Indices(indices) => indices.iter().copied().collect(),
        };
        let mut deliver =
            |index: usize, data: Result<Box<dyn Read + '_>>| deliver(sink, &entries[index], data);
        self.0.set.read_files(wanted, ctx, &mut deliver)
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(CabReader(Arc::clone(&self.0))))
    }

    fn block(&self, index: usize) -> usize {
        self.0.set.files.get(index).map_or(0, |file| file.folder)
    }
}
