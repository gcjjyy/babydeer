//! What every format has to be able to do.

mod changes;
mod content;
mod options;
mod trouble;

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
};

use super::{Rng, mutate};
use crate::{
    collect::CollectOptions,
    ctx::{CancelToken, Ctx, Observer, Progress},
    engine::{Archive, Engine},
    entry::{Entry, EntryKind, Metadata},
    error::{Error, ErrorCode, Result, ResultExt},
    format::{FormatHandler, FormatInfo, OpenOptions, WriteCaps},
    ops::{CreateRequest, EditRequest, RepackRequest},
    password::{Password, Passwords},
    reader::{ArchiveReader, Flow, Selection},
    time::Timestamp,
    writer::{CreateOptions, EntryData, NewEntry, WriteSummary},
};

/// The conformance suite for one format.
///
/// [`all`](Self::all) checks everything that applies to the format. There is
/// also a method for every single aspect, to be called from tests of their own
/// or while looking for a problem. All methods panic on failure.
#[derive(Debug)]
pub struct Conformance {
    engine: Engine,
    format: &'static FormatInfo,
    caps: WriteCaps,
    dir: tempfile::TempDir,
}

/// Kind and content by name.
type Tree = BTreeMap<String, (EntryKind, Vec<u8>)>;

/// Options that give an archive a structure of its own.
struct Variant {
    name: String,
    options: CreateOptions,
    /// Needed for reading.
    password: Option<&'static str>,
}

const FILE: EntryKind = EntryKind::File;
const DIR: EntryKind = EntryKind::Directory;
const SECRET: &str = "pässwörd 암호 1!";
const VOLUME_SIZE: u64 = 100_000;

impl Conformance {
    pub fn new(handler: Arc<dyn FormatHandler>, format_id: &str) -> Self {
        Self::with_engine(Engine::new(vec![handler]), format_id)
    }

    pub fn with_engine(engine: Engine, format_id: &str) -> Self {
        let format = engine
            .format_by_id(format_id)
            .unwrap_or_else(|| panic!("no format {format_id}"))
            .1;
        Conformance {
            caps: format.write.expect("the format must be writable"),
            engine,
            format,
            dir: tempfile::tempdir().expect("temporary folder"),
        }
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Check everything that the capabilities of the format promise, several
    /// aspects at a time. Aspects that are added to the suite later will be
    /// included. `mutations` is the number of damaged archives to try, see
    /// [`hostile_input`](Self::hostile_input).
    pub fn all(&self, mutations: u32) {
        type Aspect<'a> = (&'a str, bool, &'a (dyn Fn(&Conformance) + Sync));
        let caps = &self.caps;
        let handler = self.engine.format_by_id(self.format.id).unwrap().0;
        let has_programs = !handler.embedded_magic().is_empty();
        let several = caps.multiple_entries;
        let encrypts = !caps.encryption.is_empty();
        let aspects: [Aspect<'_>; 23] = [
            ("methods_and_levels", true, &Self::methods_and_levels),
            ("encryption", encrypts, &Self::encryption),
            ("passwords", encrypts, &Self::passwords_in_all_scripts),
            ("volumes", caps.volumes, &Self::volumes),
            ("self_extracting", has_programs, &Self::self_extracting),
            ("solid", caps.solid, &Self::solid),
            ("comment", caps.comment, &Self::comment),
            ("editing", caps.edit, &Self::editing),
            ("links", caps.symlinks || caps.hardlinks, &Self::links),
            ("many_files", several, &Self::many_files),
            ("many_entries", several, &Self::many_entries),
            ("empty_archive", several, &Self::empty_archive),
            ("empty_content", several, &Self::empty_content),
            ("unusual_names", several, &Self::unusual_names),
            ("unusual_times", several, &Self::unusual_times),
            ("metadata", several, &Self::metadata),
            ("unknown_sizes", true, &Self::unknown_sizes),
            ("unreadable_input", true, &Self::unreadable_input),
            ("raw_copies", true, &Self::raw_copies),
            ("concurrent_readers", true, &Self::concurrent_readers),
            ("same_output", true, &Self::same_output),
            ("cancellation", true, &Self::cancellation),
            ("hostile_input", true, &|suite| {
                suite.hostile_input(mutations)
            }),
        ];
        let applicable = aspects.iter().filter(|(_, applies, _)| *applies);
        let queue = Mutex::new(applicable);
        let next = || queue.lock().unwrap().next();
        let failed = Mutex::new(Vec::new());
        let work_off = || {
            while let Some((name, _, check)) = next() {
                let suite = Self::with_engine(self.engine.clone(), self.format.id);
                if catch_unwind(AssertUnwindSafe(|| check(&suite))).is_err() {
                    failed.lock().unwrap().push(*name);
                }
            }
        };
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(work_off);
            }
        });
        let failed = failed.into_inner().unwrap();
        assert!(
            failed.is_empty(),
            "{} does not pass: {}",
            self.format.id,
            failed.join(", ")
        );
    }

    fn archive_path(&self, name: &str) -> PathBuf {
        self.dir
            .path()
            .join(format!("{name}.{}", self.format.extensions[0]))
    }

    fn variants(&self) -> Vec<Variant> {
        let mut variants = vec![Variant {
            name: "plain".into(),
            options: CreateOptions::default(),
            password: None,
        }];
        if self.caps.solid {
            variants.push(Variant {
                name: "solid".into(),
                options: CreateOptions {
                    solid: Some(true),
                    ..CreateOptions::default()
                },
                password: None,
            });
        }
        for scheme in self.caps.encryption {
            for encrypt_names in [false, true] {
                if encrypt_names && !self.caps.encrypt_names {
                    continue;
                }
                let names = if encrypt_names { "hidden" } else { "readable" };
                variants.push(Variant {
                    name: format!("{} with {names} names", scheme.id),
                    options: CreateOptions {
                        password: Some(Password::new(SECRET)),
                        encryption: Some(scheme.id.to_owned()),
                        encrypt_names,
                        ..CreateOptions::default()
                    },
                    password: Some(SECRET),
                });
            }
        }
        variants
    }

    /// A folder with content that has tripped up archivers before.
    fn sample_tree(&self) -> (PathBuf, Tree) {
        let root = self.dir.path().join("입력 input");
        let mut rng = Rng(1);
        let mut tree = Tree::new();
        let mut file = |path: &str, data: Vec<u8>| {
            tree.insert(path.to_owned(), (FILE, data));
        };
        let mut text = rng.text(300_000);
        if !self.caps.multiple_entries {
            // This is all there is, and it has to fill several volumes.
            text.extend(rng.bytes(250_000));
        }
        file("text.txt", text);
        if self.caps.multiple_entries {
            file("empty.txt", Vec::new());
            file("one.bin", vec![0x42]);
            file("random.bin", rng.bytes(200_000));
            file("zeros.bin", vec![0; 1_500_000]);
            file("run.sh", b"#!/bin/sh\necho hi\n".to_vec());
            file(
                "한글 폴더/읽어 보기.txt",
                "안녕하세요".repeat(50).into_bytes(),
            );
            file("한글 폴더/日本語/😀.txt", rng.text(5_000));
            file("a/b/c/d/e/deep.txt", rng.text(70_000));
            file("photo.jpg", rng.bytes(40_000));
            file("no_extension", rng.text(10));
            tree.insert("empty folder".into(), (DIR, Vec::new()));
        }

        if !root.exists() {
            for (path, (kind, data)) in &tree {
                let full = root.join(path);
                if kind.is_dir() {
                    fs::create_dir_all(&full).unwrap();
                } else {
                    fs::create_dir_all(full.parent().unwrap()).unwrap();
                    fs::write(&full, data).unwrap();
                }
            }
            #[cfg(unix)]
            if self.caps.multiple_entries {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
            File::options()
                .write(true)
                .open(root.join("text.txt"))
                .unwrap()
                .set_modified(crate::time::to_system_time(sample_time()).unwrap())
                .unwrap();
        }
        (root, tree)
    }

    fn request(&self, output: &Path, input: &Path, options: &CreateOptions) -> CreateRequest {
        CreateRequest {
            output: output.to_path_buf(),
            format: Some(self.format.id.into()),
            inputs: vec![input.to_path_buf()],
            options: options.clone(),
            ..CreateRequest::default()
        }
    }

    /// Pack the sample tree.
    fn create(&self, name: &str, options: &CreateOptions) -> (PathBuf, Tree, WriteSummary) {
        let path = self.archive_path(name);
        let (tree, summary) = self.create_at(&path, options, &Ctx::default());
        (path, tree, summary)
    }

    fn create_at(&self, path: &Path, options: &CreateOptions, ctx: &Ctx) -> (Tree, WriteSummary) {
        let (root, tree) = self.sample_tree();
        let input = match self.caps.multiple_entries {
            true => root.clone(),
            false => root.join("text.txt"),
        };
        let request = CreateRequest {
            collect: CollectOptions {
                base: Some(root),
                ..CollectOptions::default()
            },
            ..self.request(path, &input, options)
        };
        let report = self
            .engine
            .create_from_files(&request, ctx)
            .unwrap_or_else(|e| panic!("creating {path:?} with {options:?}: {e:?}"));
        assert!(report.unreadable.is_empty());
        assert!(!report.summary.files.is_empty(), "no files reported");
        let on_disk: u64 = report
            .summary
            .files
            .iter()
            .map(|f| fs::metadata(f).unwrap().len())
            .sum();
        let program = options.stub.as_ref().map_or(0, |program| program.size());
        let written = report.summary.output_bytes + program;
        assert_eq!(written, on_disk, "wrong output size");
        assert_all_done(ctx, true);
        (tree, report.summary)
    }

    /// Write entries that do not come from the disk.
    fn write<'a>(
        &self,
        path: &Path,
        options: &CreateOptions,
        entries: impl IntoIterator<Item = NewEntry<'a>>,
        ctx: &Ctx,
    ) -> Result<WriteSummary> {
        let format = Some(self.format.id);
        let mut writer = self.engine.create(path, format, options, false, ctx)?;
        for entry in entries {
            let name = entry.path.clone();
            writer.add(entry, ctx).at_entry(name)?;
        }
        writer.finish(ctx)
    }

    fn open(&self, path: &Path, password: Option<&str>) -> Archive {
        let options = open_options(password);
        let archive = self.engine.open(path, &options, &Ctx::default());
        let archive = archive.unwrap_or_else(|e| panic!("opening {path:?}: {e:?}"));
        assert_eq!(archive.format().id, self.format.id);
        archive
    }

    /// Open an archive and compare its content with what it should be.
    fn verify(&self, path: &Path, password: Option<&str>, expected: &Tree) {
        let mut archive = self.open(path, password);
        let found = read_all(archive.reader(), &Selection::All);
        assert_eq!(found.len(), archive.entries().len(), "entries left out");
        self.compare(found.into_values(), expected);
    }

    fn compare(&self, found: impl Iterator<Item = (Entry, Vec<u8>)>, expected: &Tree) {
        if !self.caps.multiple_entries {
            // Many formats for single files do not know the name of the file.
            let found: Vec<_> = found.map(|(_, data)| data).collect();
            assert!(expected.values().map(|(_, data)| data).eq(&found));
            return;
        }
        let mut missing = expected.clone();
        for (entry, data) in found {
            let path = &entry.path;
            let Some((kind, content)) = missing.remove(path) else {
                // Formats may add folder entries for the parents of files.
                assert!(entry.is_dir(), "unexpected entry {path}");
                continue;
            };
            assert_eq!(entry.meta.kind, kind, "kind of {path}");
            assert!(data == content, "content of {path} differs");
            if path == "text.txt"
                && let Some(modified) = entry.meta.modified
            {
                assert!(
                    is_close(modified, sample_time()),
                    "modification time became {modified}"
                );
            }
            #[cfg(unix)]
            if path == "run.sh"
                && let Some(mode) = entry.meta.unix_mode
            {
                assert_eq!(mode & 0o111, 0o111, "lost the executable bit");
            }
        }
        // They may also leave out the entries of folders that contain something.
        missing.retain(|path, (kind, _)| {
            let inside = format!("{path}/");
            let is_known = !self.caps.loses_empty_folders;
            *kind != DIR || is_known && !expected.keys().any(|p| p.starts_with(&inside))
        });
        assert!(missing.is_empty(), "missing: {:?}", missing.keys());
    }
}

fn open_options(password: Option<&str>) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new(password.map(Password::new))),
        locale: Some("ko-KR".into()),
        ..OpenOptions::default()
    }
}

/// The modification time of `text.txt` in the sample tree.
fn sample_time() -> Timestamp {
    "2001-02-03T04:05:06Z".parse().unwrap()
}

/// Some formats store only every other second.
fn is_close(a: Timestamp, b: Timestamp) -> bool {
    (a.as_second() - b.as_second()).abs() <= 2
}

fn new_file<'a>(path: &str, data: EntryData<'a>) -> NewEntry<'a> {
    NewEntry {
        path: path.to_owned(),
        meta: Metadata {
            modified: Some(sample_time()),
            unix_mode: Some(0o644),
            ..Metadata::default()
        },
        data,
    }
}

/// Read the selected entries. Checks that every one is delivered once, and that
/// size and checksum are those of the content.
fn read_all(
    reader: &mut dyn ArchiveReader,
    selection: &Selection,
) -> BTreeMap<usize, (Entry, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let path = &entry.path;
        let mut content = Vec::new();
        data.read_to_end(&mut content)
            .unwrap_or_else(|e| panic!("reading {path}: {:?}", Error::from(e)));
        if entry.is_file() {
            let size = content.len() as u64;
            assert_eq!(entry.size.unwrap_or(size), size, "size of {path}");
            let crc = crc32fast::hash(&content);
            assert_eq!(entry.crc32.unwrap_or(crc), crc, "CRC-32 of {path}");
        }
        let twice = found.insert(entry.index, (entry.clone(), content));
        assert!(twice.is_none(), "{path} was delivered twice");
        Ok(Flow::Continue)
    };
    let result = reader.read_entries(selection, &Ctx::default(), &mut sink);
    result.unwrap_or_else(|e| panic!("reading: {e:?}"));
    let is_wanted = |e: &&Entry| selection.contains(e.index);
    let wanted = reader.entries().iter().filter(is_wanted).map(|e| e.index);
    assert!(wanted.eq(found.keys().copied()), "wrong entries delivered");
    found
}

/// Progress ends exactly at the announced totals. There is none for the bytes if the size
/// of a file is not known.
fn assert_all_done(ctx: &Ctx, has_sizes: bool) {
    let progress = ctx.snapshot();
    let bytes = has_sizes.then_some(progress.done_bytes);
    assert_eq!(
        (bytes, Some(progress.done_entries)),
        (progress.total_bytes, progress.total_entries),
        "progress at the end (bytes, entries)"
    );
}
