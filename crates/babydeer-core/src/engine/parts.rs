//! Archives cut into pieces that are only of use together: `name.001`,
//! `name.002`, ...

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    ctx::Ctx,
    entry::{ArchiveInfo, Entry},
    error::{Error, ErrorCode, Result},
    format::program_volume_name,
    output::VOLUME_GAP,
    reader::{ArchiveReader, EntrySink, Selection, classify},
    source::{ConcatSource, SharedSource},
    writer::RawEntry,
};

/// `name.7z.003` → (`name.7z`, `003`)
pub(super) fn split_numbered(name: &str) -> Option<(&str, &str)> {
    let (base, digits) = name.rsplit_once('.')?;
    (is_part_number(digits) && !base.is_empty()).then_some((base, digits))
}

fn is_part_number(extension: &str) -> bool {
    (3..=4).contains(&extension.len()) && extension.bytes().all(|b| b.is_ascii_digit())
}

/// All parts `name.001`, `name.002`, ... of the archive that `path` is a part of,
/// maybe with `name.000` in front, or `None` if it is a file of its own.
///
/// If the first part is a program, it is just called `name`, because Windows does not
/// start it otherwise.
pub(super) fn numbered_parts(path: &Path) -> Result<Option<Vec<PathBuf>>> {
    let extension = path.extension().and_then(|e| e.to_str());
    let (base, digits) = match (path.file_stem(), extension) {
        (Some(base), Some(digits)) if is_part_number(digits) => (base, digits),
        _ => match path.file_name() {
            Some(name) if has_program_volumes(path) => (name, "001"),
            _ => return Ok(None),
        },
    };
    let number: usize = digits.parse().unwrap_or_default();
    let name = |n: usize, width: usize| {
        let mut name = base.to_owned();
        name.push(format!(".{n:0width$}"));
        path.with_file_name(name)
    };
    // Part 1000 usually follows 999, but some programs begin with 0001.
    let width = if digits.starts_with('0') {
        digits.len()
    } else if name(1, 4).is_file() && !name(1, 3).is_file() {
        4
    } else {
        3
    };
    let program = path.with_file_name(base);
    let program = (!name(1, width).is_file() && is_program(&program)).then_some(program);
    let part = |n| match &program {
        Some(program) if n == 1 => program.clone(),
        _ => name(n, width),
    };
    // Archivers begin with 1, the program `split` with 0.
    let first = usize::from(!part(0).is_file());
    let count = (first..).take_while(|&n| part(n).is_file()).count();
    let end = first + count;
    // A gap means that a part was not downloaded or got lost.
    let gap = end + 1..end + VOLUME_GAP as usize;
    if (count > 0 && number >= end) || gap.into_iter().any(|n| part(n).is_file()) {
        return Err(Error::new(
            ErrorCode::MissingVolume,
            "a volume of the archive is missing",
        )
        .with_path(part(end)));
    }
    Ok((count > 0).then(|| (first..end).map(part).collect()))
}

/// Whether further volumes belong to this self-extracting archive.
fn has_program_volumes(path: &Path) -> bool {
    let mut others = (1..VOLUME_GAP).map(|index| program_volume_name(path, index));
    others.any(|other| other.is_file()) && is_program(path)
}

fn is_program(path: &Path) -> bool {
    let mut start = [0; 2];
    let file = File::open(path);
    file.is_ok_and(|mut file| file.read_exact(&mut start).is_ok()) && start == *b"MZ"
}

/// The part that would follow this one.
pub(super) fn part_after(last: &Path) -> Option<PathBuf> {
    let digits = last.extension()?.to_str().filter(|e| is_part_number(e))?;
    let number: usize = digits.parse().ok()?;
    let width = digits.len();
    Some(last.with_extension(format!("{:0width$}", number + 1)))
}

/// An archive in numbered parts.
///
/// Nothing tells how many of them there should be. Whoever has not downloaded the last
/// one gets an archive that ends too early, and hears here what is really wrong.
pub(super) struct InParts {
    pub archive: Box<dyn ArchiveReader>,
    /// The part that is missing if any is.
    pub next: Arc<Path>,
}

impl InParts {
    pub fn explain(error: Error, next: &Path) -> Error {
        let error = classify(error);
        if error.code() != ErrorCode::Truncated {
            return error;
        }
        let entry = error.entry().map(str::to_owned);
        let name = next.file_name().unwrap_or_default().display();
        let message = format!("the archive ends too early, so {name} is missing");
        let explained = Error::new(ErrorCode::MissingVolume, message)
            .with_path(next)
            .with_source(error);
        match entry {
            Some(entry) => explained.with_entry(entry),
            None => explained,
        }
    }
}

impl ArchiveReader for InParts {
    fn info(&self) -> &ArchiveInfo {
        self.archive.info()
    }

    fn entries(&self) -> &[Entry] {
        self.archive.entries()
    }

    fn is_listed(&self) -> bool {
        self.archive.is_listed()
    }

    fn list(&mut self, ctx: &Ctx) -> Result<()> {
        let result = self.archive.list(ctx);
        result.map_err(|e| Self::explain(e, &self.next))
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let next = &self.next;
        let mut explaining = |entry: &Entry, data: &mut dyn Read| {
            let data = &mut Explaining { data, next };
            sink.entry(entry, data)
        };
        let result = self.archive.read_entries(selection, ctx, &mut explaining);
        result.map_err(|e| Self::explain(e, next))
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(InParts {
            archive: self.archive.fork()?,
            next: Arc::clone(&self.next),
        }))
    }

    fn block(&self, index: usize) -> usize {
        self.archive.block(index)
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        let result = self.archive.read_raw(keep, ctx, sink);
        result.map_err(|e| Self::explain(e, &self.next))
    }
}

struct Explaining<'a> {
    data: &'a mut dyn Read,
    next: &'a Path,
}

impl Read for Explaining<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.data.read(buf).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                InParts::explain(e.into(), self.next).into()
            } else {
                e
            }
        })
    }
}

/// Glue several files together as one source.
pub fn concat_files(paths: &[PathBuf]) -> Result<SharedSource> {
    Ok(Arc::new(ConcatSource::from_files(paths)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the program `split` does.
    #[test]
    fn numbers_can_begin_with_zero() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["000", "001", "002"] {
            std::fs::write(dir.path().join(format!("a.tar.gz.{n}")), b"x").unwrap();
        }
        let part = |n: &str| dir.path().join(format!("a.tar.gz.{n}"));
        for n in ["000", "002"] {
            let parts = numbered_parts(&part(n)).unwrap().unwrap();
            assert_eq!(parts, [part("000"), part("001"), part("002")]);
        }
        std::fs::remove_file(part("001")).unwrap();
        for n in ["000", "002"] {
            let e = numbered_parts(&part(n)).unwrap_err();
            assert_eq!(e.code(), ErrorCode::MissingVolume);
            assert_eq!(e.path(), Some(&*part("001")));
        }
    }

    #[test]
    fn the_next_part_has_the_next_number() {
        for (last, next) in [
            ("b/a.7z.001", Some("b/a.7z.002")),
            ("a.999", Some("a.1000")),
            ("a.0009", Some("a.0010")),
            ("a.7z", None),
        ] {
            assert_eq!(part_after(Path::new(last)), next.map(PathBuf::from));
        }
    }

    #[test]
    fn numbered_volume_names() {
        assert_eq!(split_numbered("a.7z.001"), Some(("a.7z", "001")));
        assert_eq!(split_numbered("a.1000"), Some(("a", "1000")));
        assert_eq!(split_numbered("a.01"), None);
        assert_eq!(split_numbered(".001"), None);
        assert_eq!(split_numbered("a.00x"), None);
    }

    #[test]
    fn gaps_between_volumes_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["001", "002", "004"] {
            std::fs::write(dir.path().join(format!("a.7z.{n}")), n).unwrap();
        }
        for number in ["001", "004", "077"] {
            let path = dir.path().join(format!("a.7z.{number}"));
            let e = numbered_parts(&path).unwrap_err();
            assert_eq!(e.code(), ErrorCode::MissingVolume);
            assert!(e.path().unwrap().ends_with("a.7z.003"));
        }
        std::fs::write(dir.path().join("a.7z.003"), "003").unwrap();
        let parts = numbered_parts(&dir.path().join("a.7z.004")).unwrap();
        assert_eq!(parts.unwrap().len(), 4);
    }

    #[test]
    fn the_first_part_of_a_program_has_no_number() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let write = |name: &str, content: &str| std::fs::write(path(name), content).unwrap();
        let find = |name: &str| numbered_parts(&path(name)).unwrap();
        write("a.exe", "MZ...");
        assert_eq!(find("a.exe"), None);
        write("a.exe.002", "");
        let all = Some(vec![path("a.exe"), path("a.exe.002")]);
        assert_eq!(find("a.exe"), all);
        assert_eq!(find("a.exe.002"), all);
        write("a.exe.004", "");
        for name in ["a.exe", "a.exe.002"] {
            let e = numbered_parts(&path(name)).unwrap_err();
            assert_eq!(e.path(), Some(&*path("a.exe.003")));
        }
        write("b.txt", "text");
        write("b.txt.002", "");
        assert_eq!(find("b.txt"), None);
    }

    #[test]
    fn parts_are_found_from_any_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let touch = |name: &str| std::fs::write(dir.path().join(name), "").unwrap();
        let count = |name: &str| {
            let parts = numbered_parts(&dir.path().join(name)).unwrap();
            parts.map(|p| p.len())
        };
        for n in 1..=1002 {
            touch(&format!("a.7z.{n:03}"));
            touch(&format!("b.7z.{n:04}"));
        }
        for name in [
            "a.7z.001",
            "a.7z.999",
            "a.7z.1000",
            "b.7z.0001",
            "b.7z.1002",
        ] {
            assert_eq!(count(name), Some(1002), "{name}");
        }
        touch("report.2026");
        assert_eq!(count("report.2026"), None);
        assert_eq!(count("a.7z"), None);
    }
}
