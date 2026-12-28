//! Input that is odd, broken or hostile, several threads, and users who change
//! their mind.

use super::*;

impl Conformance {
    /// Input whose size becomes clear only at its end.
    pub fn unknown_sizes(&self) {
        let mut contents = vec![("long.txt", Rng(9).text(1_000_000))];
        if self.caps.multiple_entries {
            contents.push(("one byte", vec![1]));
            contents.push(("empty", Vec::new()));
            contents.push(("another.bin", Rng(10).bytes(70_000)));
        }
        for variant in self.variants() {
            let name = &variant.name;
            let path = self.archive_path(name);
            let mut readers: Vec<_> = contents
                .iter()
                .map(|(_, data)| Trickle::new(data))
                .collect();
            let entries = contents
                .iter()
                .zip(&mut readers)
                .map(|((name, _), reader)| {
                    let data = EntryData::Stream { reader, size: None };
                    new_file(name, data)
                });
            let summary = self.write(&path, &variant.options, entries, &Ctx::default());
            let summary = summary.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let total: usize = contents.iter().map(|(_, data)| data.len()).sum();
            assert_eq!(summary.input_bytes, total as u64, "{name}: input size");
            let expected = contents.iter();
            let expected = expected.map(|(path, data)| ((*path).to_owned(), (FILE, data.clone())));
            self.verify(&path, variant.password, &expected.collect());
        }
    }

    /// Input that cannot be read to its end does not ruin the archive.
    pub fn unreadable_input(&self) {
        let good = Rng(12).text(200_000);
        for variant in self.variants() {
            let name = &variant.name;
            let folder = self.dir.path().join(format!("unreadable {name}"));
            fs::create_dir(&folder).unwrap();
            let path = folder.join(self.archive_path("x").file_name().unwrap());
            if self.caps.multiple_entries {
                self.write_unreadable(&path, &variant, &good);
                continue;
            }
            for size in [None, Some(good.len() as u64)] {
                let reader = &mut Broken(&good[..100_000]);
                let entry = new_file("x", EntryData::Stream { reader, size });
                let result = self.write(&path, &variant.options, [entry], &Ctx::default());
                assert_eq!(result.unwrap_err().code(), ErrorCode::Io, "{name}");
                let left = fs::read_dir(&folder).unwrap().count();
                assert_eq!(left, 0, "{name}: files left behind");
            }
        }
    }

    fn write_unreadable(&self, path: &Path, variant: &Variant, good: &[u8]) {
        let name = &variant.name;
        // A file keeps its length in the metadata, but there is less to read from
        // here: as if it had been cut off since somebody asked for the length.
        const CUT_OFF: usize = 150_000;
        let shorter = path.with_extension("shorter");
        fs::write(&shorter, good).unwrap();
        let mut file = File::open(&shorter).unwrap();
        file.seek(SeekFrom::Start(CUT_OFF as u64)).unwrap();

        let size = Some(good.len() as u64);
        let mut broken = [good, &good[..100_000], &[]].map(Broken);
        let [unknown, known, at_once] = &mut broken;
        let stream = |name, reader, size| new_file(name, EntryData::Stream { reader, size });
        let entries = [
            new_file("first", EntryData::Bytes(good.to_vec())),
            stream("unknown size", unknown, None),
            stream("known size", known, size),
            stream("nothing", at_once, size),
            new_file(
                "shorter",
                EntryData::File {
                    file,
                    path: shorter.clone(),
                },
            ),
            new_file("last", EntryData::Bytes(good.to_vec())),
        ];
        let names = entries.each_ref().map(|e| e.path.clone());
        let recorder = Arc::new(Recorder::default());
        let ctx = Ctx::builder().observer(recorder.clone()).threads(2).build();
        let summary = self
            .write(path, &variant.options, entries, &ctx)
            .unwrap_or_else(|e| panic!("{name}: unreadable input ended everything: {e:?}"));

        let failed = |name: &str| summary.failures.iter().any(|f| f.path == name);
        for failure in &summary.failures {
            assert_eq!(failure.code, ErrorCode::Io, "{name}: {failure:?}");
        }
        for expected in ["unknown size", "known size", "nothing"] {
            assert!(failed(expected), "{name}: {expected:?} is not reported");
        }
        assert!(!failed("first") && !failed("last"), "{name}: {summary:?}");
        let finished = recorder.0.lock().unwrap();
        for entry in &names {
            let results: Vec<bool> = finished
                .iter()
                .filter(|(path, _)| path == entry)
                .map(|(_, is_ok)| *is_ok)
                .collect();
            assert_eq!(results, [!failed(entry)], "{name}: end of {entry:?}");
        }

        let mut archive = self.open(path, variant.password);
        let found = read_all(archive.reader(), &Selection::All);
        let mut intact = 0;
        for (entry, data) in found.values() {
            let readable = match &*entry.path {
                "shorter" => &good[CUT_OFF..],
                "known size" => &good[..100_000],
                "nothing" => &[],
                _ => good,
            };
            let is_right = if failed(&entry.path) {
                let end = data.iter().rposition(|byte| *byte != 0);
                readable.starts_with(&data[..end.map_or(0, |end| end + 1)])
            } else {
                intact += 1;
                // Writers may go back to the beginning of a file.
                data == readable || data == good
            };
            assert!(is_right, "{name}: wrong content in {:?}", entry.path);
        }
        assert!(
            intact >= 2,
            "{name}: only {intact} good files in the archive"
        );
    }

    /// Several forks reading different parts and the same part at the same time.
    pub fn concurrent_readers(&self) {
        const THREADS: usize = 4;
        for variant in self.variants() {
            let name = &variant.name;
            let (path, tree, _) = self.create(name, &variant.options);
            let mut archive = self.open(&path, variant.password);
            let forks: Vec<_> = (0..THREADS)
                .map_while(|_| archive.reader().fork())
                .collect();
            if forks.is_empty() {
                continue;
            }
            assert_eq!(forks.len(), THREADS, "{name}: not enough forks");
            let entries = archive.entries().to_vec();
            let mut parts: Vec<Selection> = Vec::new();
            for part in 0..THREADS {
                let is_in_part = |e: &&Entry| archive.reader.block(e.index) % THREADS == part;
                parts.push(entries.iter().filter(is_in_part).map(|e| e.index).collect());
            }
            thread::scope(|scope| {
                let workers = forks.into_iter().zip(&parts).map(|(mut fork, part)| {
                    let entries = &entries;
                    scope.spawn(move || {
                        assert!(fork.entries() == entries, "a fork lists other entries");
                        let part = read_all(&mut *fork, part);
                        (part, read_all(&mut *fork, &Selection::All))
                    })
                });
                let workers: Vec<_> = workers.collect();
                let mut found = BTreeMap::new();
                for worker in workers {
                    let (part, everything) = worker.join().expect("reading failed");
                    found.extend(part);
                    self.compare(everything.into_values(), &tree);
                }
                self.compare(found.into_values(), &tree);
            });
        }
    }

    /// The same input gives the same archive, however many threads there are.
    /// Encryption is an exception, because it needs random numbers.
    pub fn same_output(&self) {
        let mut variants = self.variants();
        variants.retain(|variant| variant.password.is_none());
        for Variant { name, options, .. } in variants {
            let mut first: Option<Vec<u8>> = None;
            for threads in [1, 4, 4] {
                let folder = tempfile::tempdir_in(self.dir.path()).unwrap();
                let path = folder
                    .path()
                    .join(self.archive_path("same").file_name().unwrap());
                let ctx = Ctx::builder().threads(threads).build();
                self.create_at(&path, &options, &ctx);
                let data = fs::read(&path).unwrap();
                let first = first.get_or_insert_with(|| data.clone());
                assert!(
                    *first == data,
                    "{name}: another result with {threads} threads"
                );
            }
        }
    }

    /// Cancelling ends reading, and a cancelled creation leaves nothing behind.
    pub fn cancellation(&self) {
        let (path, _, _) = self.create("complete", &CreateOptions::default());
        let mut archive = self.open(&path, None);
        let token = CancelToken::new();
        let ctx = Ctx::builder().cancel(token.clone()).build();
        let mut sink = |_: &Entry, _: &mut dyn Read| {
            token.cancel();
            Ok(Flow::Continue)
        };
        let result = archive.read_entries(&Selection::All, &ctx, &mut sink);
        let has_more = archive.entries().len() > 1;
        assert!(
            result.is_err_and(|e| e.is_cancelled()) || !has_more,
            "reading went on after it was cancelled"
        );

        let input = self.dir.path().join("big.bin");
        fs::write(&input, Rng(3).bytes(12_000_000)).unwrap();
        struct CancelSoon(CancelToken);
        impl Observer for CancelSoon {
            fn progress(&self, progress: &Progress) {
                if progress.done_bytes > 0 {
                    self.0.cancel();
                }
            }
        }
        let out = self.dir.path().join("cancelled");
        fs::create_dir(&out).unwrap();
        let token = CancelToken::new();
        let ctx = Ctx::builder()
            .cancel(token.clone())
            .observer(Arc::new(CancelSoon(token.clone())))
            .build();
        let output = out.join(format!("x.{}", self.format.extensions[0]));
        let options = CreateOptions {
            level: 9,
            ..CreateOptions::default()
        };
        let result = self
            .engine
            .create_from_files(&self.request(&output, &input, &options), &ctx);
        // A very fast writer may be done before the first notification.
        if token.is_cancelled()
            && let Err(e) = result
        {
            assert!(e.is_cancelled(), "{e:?}");
            assert_eq!(fs::read_dir(&out).unwrap().count(), 0, "leftover files");
        }
    }

    /// Damage archives of every flavour, see [`mutate`].
    pub fn hostile_input(&self, iterations: u32) {
        let small = self.dir.path().join("small");
        fs::create_dir_all(small.join("dir")).unwrap();
        fs::write(small.join("a.txt"), Rng(5).text(3000)).unwrap();
        fs::write(small.join("dir/b.bin"), Rng(6).bytes(500)).unwrap();
        let input = match self.caps.multiple_entries {
            true => small,
            false => small.join("a.txt"),
        };
        let mut variants = vec![CreateOptions::default()];
        for method in self.caps.methods {
            variants.push(CreateOptions {
                method: Some(method.id.into()),
                ..CreateOptions::default()
            });
        }
        for scheme in self.caps.encryption {
            variants.push(CreateOptions {
                password: Some(Password::new("pw")),
                encryption: Some(scheme.id.into()),
                encrypt_names: self.caps.encrypt_names,
                ..CreateOptions::default()
            });
        }
        let each = iterations / variants.len() as u32 + 1;
        for (i, options) in variants.iter().enumerate() {
            let path = self.archive_path(&format!("hostile-{i}"));
            self.engine
                .create_from_files(&self.request(&path, &input, options), &Ctx::default())
                .unwrap();
            let name = path.file_name().unwrap().to_string_lossy();
            mutate(&self.engine, &fs::read(&path).unwrap(), &name, each);
        }
    }
}

/// Input that ends with an error.
struct Broken<'a>(&'a [u8]);

impl Read for Broken<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.is_empty() {
            return Err(Error::new(ErrorCode::Io, "bad sector").into());
        }
        self.0.read(buf)
    }
}

/// Input that arrives in small pieces of irregular size and with interruptions,
/// as `Read` permits.
struct Trickle<'a> {
    data: &'a [u8],
    calls: usize,
}

impl<'a> Trickle<'a> {
    fn new(data: &'a [u8]) -> Self {
        Trickle { data, calls: 0 }
    }
}

impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.calls += 1;
        if self.calls.is_multiple_of(7) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let piece = buf.len().min(self.calls * 997 % 10_007);
        self.data.read(&mut buf[..piece.max(1)])
    }
}

/// Remembers with which results entries were finished.
#[derive(Default)]
struct Recorder(Mutex<Vec<(String, bool)>>);

impl Observer for Recorder {
    fn entry_finished(&self, path: &str, result: std::result::Result<(), &Error>) {
        let mut finished = self.0.lock().unwrap();
        finished.push((path.to_owned(), result.is_ok()));
    }
}
