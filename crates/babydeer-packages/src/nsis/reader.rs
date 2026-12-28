//! Reading the files of an installer.

use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Metadata, Result,
    charset::{CodePage, NameDecoder},
    ctx::OutputMeter,
    format::OpenOptions,
    reader::{
        ArchiveReader, Decoded, EntrySink, Flow, MeteredReader, Selection, VerifyingReader, deliver,
    },
    source::{SharedSource, SourceExt},
    time,
    writer::spool,
};

use super::{
    container::Container,
    script::{Content, File, Script},
};
use crate::fields::Fields;

struct Installer {
    info: ArchiveInfo,
    entries: Vec<Entry>,
    /// What each entry consists of. `None` for copies.
    contents: Vec<Option<Content>>,
    container: Container,
    is_lenient: bool,
    /// Entries that have been read since the checksum was verified, by all readers.
    read: Mutex<HashSet<usize>>,
}

#[derive(Clone)]
pub(super) struct NsisReader(Arc<Installer>);

impl NsisReader {
    pub fn open(source: &SharedSource, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let (container, script) = Container::open(source, ctx)?;
        if container.is_cut && !options.lenient {
            return Err(Error::truncated("the installer ends too early"));
        }
        let script = Script::parse(&script, ctx)?;
        let mut info = ArchiveInfo {
            format: super::FORMATS[0].id.to_owned(),
            variant: Some(script.dialect.name().to_owned()),
            solid: container.is_solid,
            damaged: container.is_cut,
            ..ArchiveInfo::default()
        };
        let decoder = (!script.dialect.is_unicode()).then(|| {
            let names = script.files.iter().map(|file| shown(&file.name));
            NameDecoder::new(names, options.encoding, options.locale.as_deref())
        });
        let is_legacy = |file: &File| std::str::from_utf8(&file.name).is_err();
        if let Some(decoder) = decoder
            && decoder.code_page() != CodePage::UTF_8
            && script.files.iter().any(|file| !file.name.is_ascii())
        {
            info.name_encoding = Some(decoder.code_page().label());
        }

        let mut entries = Vec::with_capacity(script.files.len());
        let mut contents = Vec::with_capacity(script.files.len());
        let mut holders = Holders::default();
        for (index, file) in script.files.iter().enumerate() {
            ctx.check_cancelled()?;
            let name = shown(&file.name);
            let path = match decoder {
                Some(decoder) => decoder.decode_windows_path(name),
                None => String::from_utf8_lossy(name).replace('\\', "/"),
            };
            let source = match container.is_solid {
                true => holders.find_or_add(file.content, &path, index),
                false => None,
            };
            let (size, packed_size) = match file.content {
                Content::Item(offset) if !container.is_solid => {
                    let sizes = container.sizes(offset);
                    sizes.map_or((None, None), |(size, packed)| (size, Some(packed)))
                }
                _ => (None, None),
            };
            entries.push(Entry {
                index,
                path,
                meta: Metadata {
                    modified: time::from_filetime(file.time),
                    kind: match &source {
                        Some(target) => EntryKind::Copy {
                            target: target.clone(),
                        },
                        None => EntryKind::File,
                    },
                    ..Metadata::default()
                },
                size,
                packed_size,
                method: Some(match size {
                    Some(_) => "Store".to_owned(),
                    None => container.method.name().to_owned(),
                }),
                raw_path: is_legacy(file).then(|| name.to_vec()),
                ..Entry::default()
            });
            contents.push(source.is_none().then_some(file.content));
        }
        Ok(NsisReader(Arc::new(Installer {
            info,
            entries,
            contents,
            container,
            is_lenient: options.lenient,
            read: Mutex::default(),
        })))
    }
}

/// The name without the folder that the user chooses.
fn shown(name: &[u8]) -> &[u8] {
    name.strip_prefix(b"$INSTDIR\\").unwrap_or(name)
}

/// Which entry has the data of an item, for files that a solid installer creates at several
/// places.
#[derive(Default)]
struct Holders {
    paths: HashMap<Content, (usize, String)>,
    /// The last entry with this name, which is the one that a copy refers to.
    latest: HashMap<String, usize>,
}

impl Holders {
    /// The name of an earlier entry with the same content, if there is no other one that has
    /// this name.
    fn find_or_add(&mut self, content: Content, path: &str, index: usize) -> Option<String> {
        let found = self.paths.get(&content);
        let found = found.filter(|(holder, path)| self.latest.get(path) == Some(holder));
        let found = found.map(|(_, path)| path.clone());
        if found.is_none() {
            self.paths.insert(content, (index, path.to_owned()));
        }
        self.latest.insert(path.to_owned(), index);
        found
    }
}

impl Installer {
    fn deliver(
        &self,
        index: usize,
        data: Result<Box<dyn Read + '_>>,
        sink: &mut dyn EntrySink,
    ) -> Result<Flow> {
        let Some(entry) = self.entries.get(index) else {
            return Ok(Flow::Continue);
        };
        let flow = deliver(sink, entry, data)?;
        self.lock_read().insert(index);
        Ok(flow)
    }

    fn lock_read(&self) -> MutexGuard<'_, HashSet<usize>> {
        self.read.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the last of all entries has been read. Counting begins anew then.
    fn take_complete(&self) -> bool {
        let mut read = self.lock_read();
        let is_complete = !read.is_empty() && read.len() == self.entries.len();
        if is_complete {
            read.clear();
        }
        is_complete
    }

    fn read_item(&self, content: Content, ctx: &Ctx) -> Result<Box<dyn Read + '_>> {
        match content {
            Content::Item(offset) => {
                let item = self.container.item(offset, 0, ctx)?;
                Ok(Box::new(VerifyingReader::new(item.reader, item.size, None)))
            }
            Content::Uninstaller(offset, 0) => Ok(self.container.item(offset, 0, ctx)?.reader),
            Content::Uninstaller(offset, len) => {
                let mut icons = Vec::new();
                let mut reader = self.container.item(offset, 0, ctx)?.reader;
                ctx.limits().check_decoder_memory(len.into())?;
                reader.by_ref().take(len.into()).read_to_end(&mut icons)?;
                let program = with_icons(self.container.program(ctx)?, &icons)?;
                let rest = self.container.item(offset, 1, ctx)?.reader;
                Ok(Box::new(io::Cursor::new(program).chain(rest)))
            }
        }
    }

    fn read_items(
        &self,
        wanted: &[(Content, usize)],
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<Flow> {
        for &(content, index) in wanted {
            ctx.check_cancelled()?;
            let data = self.read_item(content, ctx);
            if self.deliver(index, data, sink)? == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }

    /// Unpack a solid installer. What several entries consist of is kept until all of them have
    /// been delivered.
    fn read_stream(
        &self,
        wanted: &[(Content, usize)],
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<Flow> {
        let mut stream = self.container.stream(ctx);
        for group in wanted.chunk_by(|(a, _), (b, _)| a == b) {
            ctx.check_cancelled()?;
            // An error in the stream ends everything that comes after it.
            let mut failure = None;
            let data = match (&mut stream, group) {
                (Err(e), _) => Err(e.clone()),
                (Ok(stream), [(content, _), ..]) => {
                    self.next_item(stream, *content, &mut failure, ctx)
                }
                (Ok(_), []) => continue,
            };
            let flow = match group {
                [(_, index)] => self.deliver(*index, data, sink)?,
                _ => {
                    let kept = data.and_then(|data| self.keep(data, ctx));
                    self.deliver_copies(group, &kept, sink)?
                }
            };
            if let Some(error) = failure {
                stream = Err(error);
            }
            if flow == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }

    fn keep(&self, data: Box<dyn Read + '_>, ctx: &Ctx) -> Result<SharedSource> {
        let meter = OutputMeter::new(self.container.len());
        spool(&mut MeteredReader::new(Decoded(data), &meter, ctx), ctx)
    }

    fn deliver_copies(
        &self,
        group: &[(Content, usize)],
        kept: &Result<SharedSource>,
        sink: &mut dyn EntrySink,
    ) -> Result<Flow> {
        for (_, index) in group {
            let data = kept.as_ref().map(|kept| Box::new(kept.cursor()) as _);
            if self.deliver(*index, data.map_err(Error::clone), sink)? == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }

    fn next_item<'a>(
        &self,
        stream: &'a mut super::container::Stream<'_>,
        content: Content,
        failure: &'a mut Option<Error>,
        ctx: &Ctx,
    ) -> Result<Box<dyn Read + 'a>> {
        let (offset, icons_len) = match content {
            Content::Item(offset) => (offset, 0),
            Content::Uninstaller(offset, len) => (offset, len),
        };
        let mut open = || {
            if !stream.seek(offset)? {
                return Ok(None);
            }
            let len = stream.item_len()?;
            if icons_len == 0 {
                return Ok(Some((len, Vec::new())));
            }
            ctx.limits().check_decoder_memory(len)?;
            let mut icons = Vec::new();
            stream.by_ref().take(len).read_to_end(&mut icons)?;
            Ok(Some((stream.item_len()?, icons)))
        };
        let (len, icons) = match open() {
            Ok(Some(found)) => found,
            Ok(None) => return Err(Error::corrupt("two files of the installer overlap")),
            Err(e) => return Err(failure.insert(e).clone()),
        };
        let program = match icons_len {
            0 => Vec::new(),
            _ => with_icons(self.container.program(ctx)?, &icons)?,
        };
        let data = Watched {
            inner: stream.take(len),
            failure,
        };
        let data = VerifyingReader::new(data, Some(len), None);
        Ok(Box::new(io::Cursor::new(program).chain(data)))
    }
}

/// Remembers the error that ended a stream.
struct Watched<'a, R> {
    inner: R,
    failure: &'a mut Option<Error>,
}

impl<R: Read> Read for Watched<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).map_err(|e| {
            let error = Error::from(e);
            self.failure.insert(error).clone().into()
        })
    }
}

/// Put the icons of the uninstaller into the program.
fn with_icons(mut program: Vec<u8>, icons: &[u8]) -> Result<Vec<u8>> {
    let mut fields = Fields(icons);
    while let Some(len) = fields.u32().filter(|len| *len != 0) {
        let icon = fields.u32().and_then(|at| {
            let icon = fields.bytes(len as usize)?;
            let place = program.get_mut(at as usize..)?.get_mut(..icon.len())?;
            Some((place, icon))
        });
        let damaged = || Error::corrupt("the icons of the uninstaller are damaged");
        let (place, icon) = icon.ok_or_else(damaged)?;
        place.copy_from_slice(icon);
    }
    Ok(program)
}

impl ArchiveReader for NsisReader {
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
        let installer = &*self.0;
        let mut wanted = Vec::new();
        for (index, content) in installer.contents.iter().enumerate() {
            match content {
                _ if !selection.contains(index) => {}
                Some(content) => wanted.push((*content, index)),
                None => {
                    if installer.deliver(index, Ok(Box::new(io::empty())), sink)? == Flow::Stop {
                        return Ok(());
                    }
                }
            }
        }
        wanted.sort_by_key(|(content, index)| match content {
            Content::Item(offset) | Content::Uninstaller(offset, _) => (*offset, *index),
        });
        let flow = match installer.container.is_solid {
            true => installer.read_stream(&wanted, ctx, sink)?,
            false => installer.read_items(&wanted, ctx, sink)?,
        };
        if flow == Flow::Stop {
            return Ok(());
        }

        // There is one checksum for everything. It costs as much as reading the file once
        // more, which is too much for a single small file.
        let is_complete = installer.take_complete();
        if is_complete && !installer.is_lenient && !installer.container.verify(ctx)? {
            let message = "the checksum of the installer is wrong, some files may be damaged";
            return Err(Error::checksum(message));
        }
        Ok(())
    }

    /// Files of a solid installer cannot be unpacked independently of each other.
    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        (!self.0.container.is_solid).then(|| Box::new(self.clone()) as _)
    }

    fn block(&self, index: usize) -> usize {
        match self.0.container.is_solid {
            true => 0,
            false => index,
        }
    }
}
