//! Content that is out of the ordinary.

use super::*;

impl Conformance {
    /// Symbolic and hard links, as far as the format has them.
    pub fn links(&self) {
        let symlink = |target: &str| EntryKind::Symlink {
            target: target.into(),
        };
        let content = Rng(8).text(50_000);
        let mut entries = vec![("폴더/target.txt", FILE)];
        if self.caps.symlinks {
            entries.push(("symlink", symlink("폴더/target.txt")));
            entries.push(("폴더/outside", symlink("../../no such file")));
            entries.push(("absolute", symlink("/etc/hosts")));
        }
        if self.caps.hardlinks {
            let target = "폴더/target.txt".to_owned();
            entries.push(("hard link", EntryKind::Hardlink { target }));
        }
        let path = self.archive_path("links");
        let new = entries.iter().map(|(name, kind)| NewEntry {
            path: (*name).to_owned(),
            meta: Metadata {
                kind: kind.clone(),
                ..Metadata::default()
            },
            data: match kind.is_file() {
                true => EntryData::Bytes(content.clone()),
                false => EntryData::Empty,
            },
        });
        let options = CreateOptions::default();
        let summary = self.write(&path, &options, new, &Ctx::default());
        summary.unwrap_or_else(|e| panic!("writing links: {e:?}"));
        let archive = self.open(&path, None);
        let index = |name: &str| {
            let found = archive.entries().iter().find(|e| e.path == name);
            found.unwrap_or_else(|| panic!("{name} is missing")).index
        };
        // All names of a file are equal, and not every format remembers which was first.
        let (mut first, mut second) = ("폴더/target.txt", "hard link");
        if self.caps.hardlinks && !archive.entries()[index(first)].is_file() {
            (first, second) = (second, first);
            let target = first.to_owned();
            entries.retain(|(name, _)| ![first, second].contains(name));
            entries.push((first, EntryKind::File));
            entries.push((second, EntryKind::Hardlink { target }));
        }
        for (name, kind) in &entries {
            let found = &archive.entries()[index(name)].meta.kind;
            assert_eq!(found, kind, "{name}");
        }
        if self.caps.hardlinks {
            let data = archive.link_targets().get(&index(second)).copied();
            assert_eq!(data, Some(index(first)));
        }
        #[cfg(unix)]
        if self.caps.symlinks {
            for variant in self.variants() {
                self.late_link(&variant);
            }
        }
    }

    /// A link behind a lot of data, which may be encrypted. When the archive is opened,
    /// its target cannot be known.
    #[cfg(unix)]
    fn late_link(&self, variant: &Variant) {
        use crate::extract::{ExtractOptions, FolderMode};

        let Variant { name, options, .. } = variant;
        let kind = EntryKind::Symlink {
            target: "data".into(),
        };
        let link = NewEntry {
            path: "link".into(),
            meta: Metadata {
                kind,
                ..Metadata::default()
            },
            data: EntryData::Empty,
        };
        let data = new_file("data", EntryData::Bytes(vec![7; 6 << 20]));
        let path = self.archive_path(&format!("{name} with a link"));
        let written = self.write(&path, options, [data, link], &Ctx::default());
        written.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let options = ExtractOptions {
            folder: FolderMode::Never,
            ..ExtractOptions::new(self.dir.path().join(format!("{name} with a link out")))
        };
        let mut archive = self.open(&path, variant.password);
        let report = archive.extract(&options, &Ctx::default()).unwrap();
        assert!(report.is_complete(), "{name}: {report:?}");
        let target = fs::read_link(options.dest.join("link"));
        assert_eq!(target.ok().as_deref(), Some(Path::new("data")), "{name}");
    }

    /// More than a thousand small files, extracted to disk (in parallel if
    /// possible).
    pub fn many_files(&self) {
        let root = self.dir.path().join("many");
        let mut rng = Rng(7);
        for i in 0..1500 {
            let folder = root.join(format!("d{}", i % 20));
            fs::create_dir_all(&folder).unwrap();
            let len = rng.below(9000);
            fs::write(folder.join(format!("파일{i}.txt")), rng.text(len)).unwrap();
        }
        let path = self.archive_path("many");
        let ctx = Ctx::builder().threads(4).build();
        self.engine
            .create_from_files(&self.request(&path, &root, &CreateOptions::default()), &ctx)
            .unwrap();
        let ctx = Ctx::builder().threads(4).build();
        let mut archive = self.open(&path, None);
        let out = self.dir.path().join("many-out");
        let report = archive
            .extract(&crate::extract::ExtractOptions::new(&out), &ctx)
            .unwrap();
        assert!(report.is_complete(), "{:?}", report.failures);
        assert_eq!(report.files, 1500);
        for entry in walkdir::WalkDir::new(&root) {
            let entry = entry.unwrap();
            if entry.file_type().is_file() {
                let relative = entry.path().strip_prefix(&root).unwrap();
                let copy = out.join("many").join(relative);
                assert!(
                    fs::read(entry.path()).unwrap() == fs::read(&copy).unwrap(),
                    "{copy:?} differs"
                );
            }
        }
    }

    /// More entries than fit into the 16-bit counters of old formats.
    pub fn many_entries(&self) {
        const COUNT: usize = 70_000;
        let content = |i: usize| i.to_string().into_bytes();
        let entries = (0..COUNT).map(|i| {
            let name = format!("{}/{i}", i % 100);
            new_file(&name, EntryData::Bytes(content(i)))
        });
        let path = self.archive_path("many entries");
        let options = CreateOptions {
            level: 1,
            ..CreateOptions::default()
        };
        if let Err(e) = self.write(&path, &options, entries, &Ctx::default()) {
            // Better than an archive that cannot be read.
            assert_eq!(e.code(), ErrorCode::UnsupportedOperation, "{e:?}");
            return;
        }
        let mut archive = self.open(&path, None);
        let found = read_all(archive.reader(), &Selection::All);
        let files = found.values().filter(|(entry, _)| entry.is_file());
        assert_eq!(files.clone().count(), COUNT);
        for (entry, data) in files {
            let number = entry.path.split('/').nth(1).unwrap();
            assert!(data == number.as_bytes(), "{} has {data:?}", entry.path);
        }
    }

    /// An archive without entries can be created and opened.
    pub fn empty_archive(&self) {
        let path = self.archive_path("empty");
        self.write(&path, &CreateOptions::default(), [], &Ctx::default())
            .unwrap();
        assert!(self.open(&path, None).entries().is_empty());
    }

    /// Nothing but empty files and folders, so that there is no data at all.
    pub fn empty_content(&self) {
        for variant in self.variants() {
            let name = &variant.name;
            let path = self.archive_path(name);
            let mut nothing = io::empty();
            let folder = |path: &str| NewEntry {
                path: path.to_owned(),
                meta: Metadata {
                    kind: DIR,
                    ..Metadata::default()
                },
                data: EntryData::Empty,
            };
            let entries = [
                new_file("1.txt", EntryData::Empty),
                folder("a"),
                folder("a/b"),
                new_file("a/b/2.txt", EntryData::Bytes(Vec::new())),
                folder("다른 폴더/without parent"),
                new_file(
                    "3.txt",
                    EntryData::Stream {
                        reader: &mut nothing,
                        size: None,
                    },
                ),
            ];
            let expected = entries.iter();
            let expected = expected.map(|e| (e.path.clone(), (e.meta.kind.clone(), Vec::new())));
            let expected: Tree = expected.collect();
            self.write(&path, &variant.options, entries, &Ctx::default())
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            self.verify(&path, variant.password, &expected);
        }
    }

    /// Names come back exactly as they were, or somebody is told.
    pub fn unusual_names(&self) {
        let long_path = vec!["a folder with a rather long name"; 20].join("/");
        let mut names: Vec<String> = [
            // The same text as one character per syllable and in parts.
            "\u{ac00}\u{b098}.txt",
            "\u{1100}\u{1161}\u{1102}\u{1161}.txt",
            "\u{e9}t\u{e9}",
            "e\u{301}te\u{301}",
            "😀 👨\u{200d}👩\u{200d}👧.txt",
            "README",
            "readme",
            " space at both ends ",
            "ends with a dot.",
            ".hidden",
            "quote ' and \" and % and #",
            "語/ルビ/ｶﾅ.txt",
            "العربية.txt",
        ]
        .map(str::to_owned)
        .into();
        names.push("a".repeat(200));
        names.push("가".repeat(200));
        names.push(format!("{long_path}/file.txt"));
        let path = self.archive_path("names");
        let content = |name: &str| format!("content of {name}").into_bytes();
        let ctx = loop {
            let ctx = Ctx::default();
            let entries = names
                .iter()
                .map(|name| new_file(name, EntryData::Bytes(content(name))));
            match self.write(&path, &CreateOptions::default(), entries, &ctx) {
                Ok(_) => break ctx,
                Err(e) => {
                    let refused = e.entry().unwrap_or_else(|| panic!("which entry? {e:?}"));
                    let before = names.len();
                    names.retain(|name| name != refused);
                    assert!(names.len() < before, "{e:?}");
                }
            }
        };
        assert!(names.iter().any(|name| name == "README"));
        let warnings = ctx.warnings();
        let is_announced = |name: &str| {
            let mut warnings = warnings.iter().filter(|w| w.code == "name_changed");
            warnings.any(|w| w.entry.as_deref() == Some(name))
        };
        let mut archive = self.open(&path, None);
        let found = read_all(archive.reader(), &Selection::All);
        for name in names.iter().filter(|name| !is_announced(name)) {
            let entry = found.values().find(|(entry, _)| entry.path == *name);
            let Some((_, data)) = entry else {
                let found: Vec<_> = found.values().map(|(e, _)| &e.path).collect();
                panic!("{name:?} was changed without a warning; there are {found:?}");
            };
            assert!(*data == content(name), "content of {name:?} differs");
        }
    }

    /// Times come back as they were, give or take two seconds, or somebody is
    /// told.
    pub fn unusual_times(&self) {
        let times = [
            "1601-01-01T12:00:00Z",
            "1969-12-31T12:00:00Z",
            "1975-06-15T12:00:00Z",
            "2001-02-03T04:05:06Z",
            "2024-02-29T12:00:00.123456789Z",
            "2038-01-20T12:00:00Z",
            "2107-12-01T12:00:00Z",
            "2110-01-01T12:00:00Z",
            "2500-01-01T12:00:00Z",
        ];
        let entries = times.iter().map(|time| {
            let mut entry = new_file(&time.replace(':', "-"), EntryData::Bytes(b"x".into()));
            entry.meta.modified = Some(time.parse().unwrap());
            entry
        });
        let mut undated = new_file("undated", EntryData::Empty);
        undated.meta.modified = None;
        let path = self.archive_path("times");
        let ctx = Ctx::default();
        self.write(
            &path,
            &CreateOptions::default(),
            entries.chain([undated]),
            &ctx,
        )
        .unwrap_or_else(|e| panic!("writing unusual times: {e:?}"));
        let warnings = ctx.warnings();
        let archive = self.open(&path, None);
        let modified = |name: &str| {
            let entry = archive.entries().iter().find(|e| e.path == name);
            entry.unwrap().meta.modified
        };
        if modified("2001-02-03T04-05-06Z").is_none() {
            // The format has no times at all.
            return;
        }
        for time in times {
            let name = time.replace(':', "-");
            let is_announced = warnings
                .iter()
                .any(|w| w.code == "time_changed" && w.entry.as_deref() == Some(&*name));
            let expected: Timestamp = time.parse().unwrap();
            let found = modified(&name);
            assert!(
                is_announced || found.is_some_and(|found| is_close(found, expected)),
                "{time} became {found:?} without a warning"
            );
        }
    }

    /// Whatever a format stores besides the content comes back unchanged.
    pub fn metadata(&self) {
        const VISIBLE_ATTRIBUTES: u32 = 0x07;
        let given = |kind: EntryKind| Metadata {
            kind,
            modified: Some(sample_time()),
            accessed: Some("2003-03-03T03:03:03Z".parse().unwrap()),
            created: Some("1999-09-09T09:09:09Z".parse().unwrap()),
            unix_mode: Some(0o750),
            dos_attributes: Some(0x22),
            uid: Some(1234),
            gid: Some(70_000),
            user: Some("someone".into()),
            group: Some("그룹".into()),
            comment: Some("a remark".into()),
        };
        let mut entries = Vec::new();
        for (name, kind, data) in [("file", FILE, "content"), ("folder", DIR, "")] {
            entries.push(NewEntry {
                path: name.into(),
                meta: given(kind),
                data: EntryData::Bytes(data.into()),
            });
        }
        let path = self.archive_path("metadata");
        self.write(&path, &CreateOptions::default(), entries, &Ctx::default())
            .unwrap_or_else(|e| panic!("writing metadata: {e:?}"));
        let archive = self.open(&path, None);
        for entry in archive.entries() {
            let given = given(entry.meta.kind.clone());
            let found = &entry.meta;
            for (what, found, given) in [
                ("modification", found.modified, given.modified),
                ("access", found.accessed, given.accessed),
                ("creation", found.created, given.created),
            ] {
                let is_right = found.is_none_or(|found| is_close(found, given.unwrap()));
                assert!(is_right, "the {what} time became {found:?}");
            }
            let found = Metadata {
                modified: given.modified,
                accessed: given.accessed,
                created: given.created,
                unix_mode: found.unix_mode.or(given.unix_mode),
                dos_attributes: found.dos_attributes.map_or(given.dos_attributes, |a| {
                    Some(a & VISIBLE_ATTRIBUTES | 0x20)
                }),
                uid: found.uid.or(given.uid),
                gid: found.gid.or(given.gid),
                user: found.user.clone().or(given.user.clone()),
                group: found.group.clone().or(given.group.clone()),
                comment: found.comment.clone().or(given.comment.clone()),
                ..given.clone()
            };
            assert_eq!(found, given, "{}", entry.path);
        }
    }
}
