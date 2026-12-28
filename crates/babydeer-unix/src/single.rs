//! A single compressed file, presented as an archive with one entry.

use std::{
    io::{self, Read},
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, Error, ErrorCode, Metadata, Result,
    charset::NameDecoder,
    format::{Input, OpenOptions},
    output::Output,
    reader::{ArchiveReader, EntrySink, Selection, deliver},
    source::{SharedSource, SourceExt},
    time,
    writer::{ArchiveWriter, CreateOptions, NewEntry, ProgressReader, WriteSummary},
};

use crate::codec::{Codec, Decoding, Encoding, GzipHeader, Unpacked};

/// Extensions that stand for two at once.
const SHORT_EXTENSIONS: &[(&str, &str)] = &[
    (".tgz", ".tar"),
    (".taz", ".tar"),
    (".tbz", ".tar"),
    (".tbz2", ".tar"),
    (".txz", ".tar"),
    (".tzst", ".tar"),
    (".tbr", ".tar"),
    (".tlz", ".tar"),
    (".tlz4", ".tar"),
    (".svgz", ".svg"),
    (".emz", ".emf"),
    (".wmz", ".wmf"),
    (".cpgz", ".cpio"),
];

pub(crate) struct SingleReader {
    unpacked: Arc<Unpacked>,
    info: ArchiveInfo,
    entries: [Entry; 1],
}

impl SingleReader {
    pub fn new(
        format: &str,
        extensions: &[&str],
        input: Input,
        codec: Codec,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Self> {
        let mut path = name_of_content(&input.name, extensions);
        let mut comment = None;
        let mut modified = None;
        let head = input.source.read_up_to_at(0, 64 << 10)?;
        if let Some(header) = GzipHeader::of(&head).filter(|_| codec == Codec::Gzip) {
            modified = (header.modified != 0)
                .then(|| time::from_unix(header.modified.into()))
                .flatten();
            let texts = [&header.name[..], &header.comment];
            let decoder = NameDecoder::new(texts, options.encoding, options.locale.as_deref());
            // Some programs store the whole path.
            let stored = decoder.decode_windows_path(&header.name);
            let stored = stored.rsplit('/').next().unwrap_or_default();
            if !matches!(stored, "" | "." | "..") {
                path = stored.to_owned();
            }
            if !header.comment.is_empty() {
                comment = Some(decoder.decode(&header.comment));
            }
        }
        let entry = Entry {
            path,
            meta: Metadata {
                modified,
                ..Metadata::default()
            },
            size: codec.unpacked_size(&input.source),
            packed_size: Some(input.source.size()),
            method: Some(codec.method().to_owned()),
            ..Entry::default()
        };
        let decoding = Decoding {
            limits: *ctx.limits(),
            threads: ctx.threads(),
            lenient: options.lenient,
        };
        Ok(SingleReader {
            unpacked: Arc::new(Unpacked::new(input.source, codec, decoding)),
            info: ArchiveInfo {
                format: format.to_owned(),
                comment,
                ..ArchiveInfo::default()
            },
            entries: [entry],
        })
    }
}

/// The name without the extension that stands for the compression.
fn name_of_content(name: &str, extensions: &[&str]) -> String {
    let lower = name.to_ascii_lowercase();
    let stem = |extension: &str| {
        let stem = lower
            .strip_suffix(extension)
            .filter(|stem| !stem.is_empty())?;
        name.get(..stem.len())
    };
    for (short, long) in SHORT_EXTENSIONS {
        if let Some(stem) = stem(short) {
            return format!("{stem}{long}");
        }
    }
    for extension in extensions {
        if let Some(stem) = stem(&format!(".{extension}")) {
            return stem.to_owned();
        }
    }
    // The content must not take the place of the compressed file.
    match name {
        "" => "content".to_owned(),
        _ => format!("{name}.out"),
    }
}

impl ArchiveReader for SingleReader {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let [entry] = &self.entries;
        if !selection.contains(entry.index) {
            return Ok(());
        }
        let source: SharedSource = Arc::clone(&self.unpacked) as _;
        let content = self.unpacked.reporting(source.cursor(), ctx);
        deliver(sink, entry, Ok(Box::new(content)))?;
        self.info.damaged = self.unpacked.is_damaged();
        self.unpacked.warn_about_rest(ctx);
        Ok(())
    }
}

/// Content is read in portions of this size.
const PORTION: usize = 256 << 10;

pub(crate) struct SingleWriter {
    codec: Codec,
    /// Nothing is written before there is an entry, as its name comes first.
    output: Option<Output>,
    level: u8,
    dictionary: Option<u32>,
    summary: WriteSummary,
}

impl SingleWriter {
    pub fn new(
        codec: Codec,
        output: Output,
        options: &CreateOptions,
        dictionary: Option<u32>,
    ) -> Self {
        SingleWriter {
            codec,
            output: Some(output),
            level: options.level,
            dictionary,
            summary: WriteSummary::default(),
        }
    }
}

impl ArchiveWriter for SingleWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry {
            path,
            meta,
            mut data,
        } = entry;
        let Some(output) = self.output.take_if(|_| self.summary.entries == 0) else {
            return Err(Error::unsupported_operation(
                "the format can only hold a single file",
            ));
        };
        if !meta.kind.is_file() {
            return Err(Error::unsupported_operation(
                "the format can only hold a file, no folder or link",
            ));
        }
        let size = data.size_hint();
        let modified = meta.modified.map(|time| time::to_unix_nanos(time).0);
        let stored = modified.and_then(|time| u32::try_from(time).ok());
        // The other formats never store a time.
        if self.codec == Codec::Gzip && stored.is_none() && modified.is_some() {
            let message = "gzip can only store times between 1970 and 2106";
            ctx.warn("time_changed", message, Some(&path));
        }
        let encoding = Encoding {
            level: self.level,
            size,
            name: path.rsplit('/').next(),
            modified: stored,
            dictionary: self.dictionary,
        };
        let mut encoder = self.codec.encoder(output, &encoding, ctx)?;
        // A file that is growing just now is packed as far as announced.
        let content = data.open()?.take(size.unwrap_or(u64::MAX));
        let mut content = ProgressReader::new(content, ctx);
        let mut buffer = vec![0; PORTION];
        loop {
            match content.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => encoder.write_all(&buffer[..n])?,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        if size.is_some_and(|size| size != content.count()) {
            return Err(Error::new(
                ErrorCode::Io,
                "the file became shorter while it was being read",
            ));
        }
        self.output = Some(encoder.finish()?);
        self.summary.entries = 1;
        self.summary.input_bytes = content.count();
        ctx.finish_entry(&path, Ok(()));
        Ok(())
    }

    fn finish(mut self: Box<Self>, _ctx: &Ctx) -> Result<WriteSummary> {
        let output = self.output.take().filter(|_| self.summary.entries == 1);
        let output = output.ok_or_else(|| Error::invalid_argument("there is nothing to pack"))?;
        self.summary.output_bytes = output.len();
        self.summary.files = output.commit()?;
        Ok(self.summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_their_extension() {
        for (name, content) in [
            ("a.txt.gz", "a.txt"),
            ("Report.GZ", "Report"),
            ("backup.tgz", "backup.tar"),
            ("logo.svgz", "logo.svg"),
            ("한글.txt.gz", "한글.txt"),
            // Nothing would be left, or the content would replace the file.
            (".gz", ".gz.out"),
            ("data", "data.out"),
            ("", "content"),
        ] {
            assert_eq!(name_of_content(name, &["gz"]), content, "{name}");
        }
    }
}
