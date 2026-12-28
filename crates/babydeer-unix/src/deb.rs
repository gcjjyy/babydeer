//! Debian packages: deb, udeb and ipk.
//!
//! A package is an [`ar`](crate::ar) archive with these members:
//!
//! * `debian-binary` has the version of the format, which is 2.0.
//! * `control.tar` has what is meant for the package manager, first of all the file
//!   `control` with the name, the version and the description.
//! * `data.tar` has the files that get installed.
//!
//! Both archives are compressed in one way or another. In packages for OpenWrt the members
//! may also be in a `tar.gz`.
//!
//! What is installed is shown as it is, and what is meant for the package manager in a
//! folder `DEBIAN`. This is also how a folder has to look for `dpkg-deb` to make a package
//! of it.

use std::io::Read;

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Result,
    format::OpenOptions,
    reader::{ArchiveReader, EntrySink, Flow, Selection},
    source::{SharedSource, SourceExt},
};

use crate::{
    ar,
    codec::Codec,
    sequence::{Input, Place, Scan, Walker},
    tar::{self, TarReader},
};

const VERSION: &[u8] = b"debian-binary";
const FOLDER: &str = "DEBIAN/";
/// `control` files are much shorter.
const MAX_CONTROL_LEN: u64 = 1 << 20;
/// How much of a file is looked at to see what it is.
const HEAD_LEN: usize = 64 << 10;

/// Whether an [`ar`](crate::ar) or [`tar`](crate::tar) archive that begins like this is a
/// package.
pub(crate) fn is_header(head: &[u8]) -> bool {
    match head.strip_prefix(ar::MAGIC) {
        Some(member) => member.starts_with(VERSION),
        None => {
            let name = head.strip_prefix(b"./").unwrap_or(head);
            let end = name.strip_prefix(VERSION);
            end.is_some_and(|end| end.starts_with(b"\0")) && tar::is_header(head)
        }
    }
}

pub(crate) struct DebReader {
    control: TarReader,
    files: TarReader,
    info: ArchiveInfo,
    /// First those of `control`, then those of `files`.
    entries: Vec<Entry>,
}

/// Where the members of a package are.
#[derive(Default)]
struct Members {
    version: String,
    control: Option<Place>,
    files: Option<Place>,
}

impl Members {
    fn find<S: Scan>(input: &Input, options: &OpenOptions, ctx: &Ctx) -> Result<Members> {
        let mut members = Members::default();
        let mut scanner = S::new(Walker::new(input, options.lenient, 0));
        while members.control.is_none() || members.files.is_none() {
            let Some(member) = scanner.next(ctx)? else {
                break;
            };
            let name = &S::name(&member).bytes[..];
            let name = name.strip_prefix(b"./").unwrap_or(name);
            let place = S::place(&member);
            if name == VERSION {
                let version = input.source().read_up_to_at(place.data, 16)?;
                let version = version.split(|byte| *byte == b'\n').next();
                let version = String::from_utf8_lossy(version.unwrap_or_default());
                if !version.starts_with("2.") {
                    return Err(Error::unsupported_format(format!(
                        "packages in version {version:?} of the format"
                    )));
                }
                members.version = version.into_owned();
            } else if name.starts_with(b"control.tar") {
                members.control.get_or_insert(place);
            } else if name.starts_with(b"data.tar") {
                members.files.get_or_insert(place);
            }
        }
        Ok(members)
    }
}

/// Open one of the archives in a package.
fn open(
    input: &Input,
    place: Option<Place>,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<TarReader> {
    let place = place.ok_or_else(|| Error::corrupt("a part of the package is missing"))?;
    let source = input.source();
    let mut len = place.stored;
    if options.lenient {
        len = len.min(source.size().saturating_sub(place.data));
    }
    let part: SharedSource = source.slice(place.data, len)?;
    let head = part.read_up_to_at(0, HEAD_LEN)?;
    let codec = match Codec::detect(&head) {
        // The guess is only good for something unknown.
        Some(Codec::Lzma) | None if tar::is_header(&head) => None,
        None if head.iter().any(|byte| *byte != 0) => {
            return Err(Error::unsupported_method(
                "a part of the package is packed in an unknown way",
            ));
        }
        codec => codec,
    };
    TarReader::new("deb", Input::new(part, codec, options, ctx), options, ctx)
}

impl DebReader {
    pub fn new(source: SharedSource, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let head = source.read_up_to_at(0, HEAD_LEN)?;
        let (input, members);
        if head.starts_with(ar::MAGIC) {
            input = Input::Plain(source);
            members = Members::find::<ar::Scanner>(&input, options, ctx)?;
        } else {
            let codec = Codec::detect(&head).filter(|_| !is_header(&head));
            input = Input::new(source, codec, options, ctx);
            members = Members::find::<tar::Scanner>(&input, options, ctx)?;
        }

        // The description is needed at once, so everything is read in one go.
        let mut control = open(&input, members.control, options, ctx)?;
        let mut text = Vec::new();
        let result = control.read_entries(
            &Selection::All,
            ctx,
            &mut |entry: &Entry, data: &mut dyn Read| {
                if entry.path == "control" && entry.is_file() {
                    text.clear();
                    data.take(MAX_CONTROL_LEN).read_to_end(&mut text)?;
                }
                Ok(Flow::Continue)
            },
        );
        let is_readable = match result {
            Err(e) if !options.lenient || e.is_cancelled() => return Err(e),
            result => result.is_ok(),
        };
        let files = open(&input, members.files, options, ctx)?;
        let mut reader = DebReader {
            info: ArchiveInfo {
                format: "deb".to_owned(),
                variant: Some(members.version).filter(|version| !version.is_empty()),
                comment: facts(&String::from_utf8_lossy(&text)),
                solid: files.info().solid,
                damaged: !is_readable,
                ..ArchiveInfo::default()
            },
            entries: Vec::new(),
            control,
            files,
        };
        reader.update();
        Ok(reader)
    }

    /// Take over what is known about the parts.
    fn update(&mut self) {
        let control = self.control.entries();
        let files = self.files.entries();
        let first = control.len();
        let control = control.iter().map(moved);
        let files = files.iter().map(|entry| Entry {
            index: first + entry.index,
            ..entry.clone()
        });
        self.entries = control.chain(files).collect();
        self.info.name_encoding = self.files.info().name_encoding.clone();
        self.info.damaged |= self.control.info().damaged || self.files.info().damaged;
    }
}

/// Put an entry into the folder for the package manager.
fn moved(entry: &Entry) -> Entry {
    let mut entry = entry.clone();
    entry.path.insert_str(0, FOLDER);
    if let Some(raw) = &mut entry.raw_path {
        raw.splice(..0, FOLDER.bytes());
    }
    if let EntryKind::Hardlink { target } = &mut entry.meta.kind {
        target.insert_str(0, FOLDER);
    }
    entry
}

/// What the `control` file says about the package.
fn facts(control: &str) -> Option<String> {
    let mut facts = String::new();
    for key in [
        "Package",
        "Version",
        "Architecture",
        "Maintainer",
        "Homepage",
        "Description",
    ] {
        let mut lines = control.lines().skip_while(|line| {
            let name = line.split_once(':').map(|(name, _)| name);
            !name.is_some_and(|name| name.eq_ignore_ascii_case(key))
        });
        let Some((_, value)) = lines.next().and_then(|line| line.split_once(':')) else {
            continue;
        };
        facts.push_str(&format!("{key}: {}\n", value.trim()));
        // More lines begin with a space. Those with nothing but a dot are empty.
        for line in lines.map_while(|line| line.strip_prefix([' ', '\t'])) {
            facts.push_str(if line.trim_end() == "." { "" } else { line });
            facts.push('\n');
        }
    }
    let facts = facts.trim_end();
    (!facts.is_empty()).then(|| facts.to_owned())
}

/// Hands entries on with the numbers and names they have in the package.
struct Renumbered<'a> {
    sink: &'a mut dyn EntrySink,
    first: usize,
    is_control: bool,
    is_stopped: bool,
}

impl EntrySink for Renumbered<'_> {
    fn entry(&mut self, entry: &Entry, data: &mut dyn Read) -> Result<Flow> {
        let mut entry = if self.is_control {
            moved(entry)
        } else {
            entry.clone()
        };
        entry.index += self.first;
        let flow = self.sink.entry(&entry, data)?;
        self.is_stopped = flow == Flow::Stop;
        Ok(flow)
    }
}

impl ArchiveReader for DebReader {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn is_listed(&self) -> bool {
        self.files.is_listed()
    }

    fn list(&mut self, ctx: &Ctx) -> Result<()> {
        let result = self.files.list(ctx);
        self.update();
        result
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let first = self.control.entries().len();
        let part = |from: usize, to: usize| match selection {
            Selection::All => Selection::All,
            Selection::Indices(set) => set.range(from..to).map(|index| index - from).collect(),
        };
        let mut sink = Renumbered {
            sink,
            first: 0,
            is_control: true,
            is_stopped: false,
        };
        let selected = part(0, first);
        if !selected.is_empty() {
            self.control.read_entries(&selected, ctx, &mut sink)?;
        }
        let selected = part(first, usize::MAX);
        if sink.is_stopped || selected.is_empty() {
            return Ok(());
        }
        sink.first = first;
        sink.is_control = false;
        let was_listed = self.files.is_listed();
        let result = self.files.read_entries(&selected, ctx, &mut sink);
        if !was_listed {
            self.update();
        }
        result
    }

    /// Whether an entry is in the first or the second archive.
    fn block(&self, index: usize) -> usize {
        usize::from(index >= self.control.entries().len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_come_in_a_fixed_order() {
        let control = "Package: a\nversion:1.0\nDepends: b\nDescription: Short\n Long\n .\n   more\n\
                       Architecture: all\n";
        let expected =
            "Package: a\nVersion: 1.0\nArchitecture: all\nDescription: Short\nLong\n\n  more";
        assert_eq!(facts(control).as_deref(), Some(expected));
        assert_eq!(facts("nothing\n of use"), None);
    }
}
