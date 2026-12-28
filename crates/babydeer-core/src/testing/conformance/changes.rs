//! Making a new version of an archive.

use super::*;

impl Conformance {
    /// Add, replace, rename, move and delete, also in encrypted archives.
    pub fn editing(&self) {
        assert!(self.caps.edit, "format cannot be edited");
        for variant in self.variants() {
            let (name, password) = (&variant.name, variant.password);
            let (path, mut tree, _) = self.create(name, &variant.options);
            let extra = self.dir.path().join("extra");
            fs::create_dir_all(&extra).unwrap();
            fs::write(extra.join("one.bin"), b"replaced").unwrap();
            fs::write(extra.join("새 파일.txt"), b"added").unwrap();

            let archive = self.open(&path, password);
            let index = |p: &str| {
                let found = archive.entries().iter().find(|e| e.path == p);
                found.unwrap_or_else(|| panic!("no entry {p}")).index
            };
            let mut request = EditRequest {
                delete: [index("random.bin")].into(),
                rename: [(index("text.txt"), "moved/text two.txt".to_owned())].into(),
                add: vec![extra.join("one.bin"), extra.join("새 파일.txt")],
                new_folders: vec!["new folder".into()],
                ..EditRequest::default()
            };
            if let Some(folder) = archive.entries().iter().find(|e| e.path == "한글 폴더") {
                request.rename.insert(folder.index, "renamed".into());
            }
            let folder_renamed = request.rename.len() == 2;
            let ctx = Ctx::default();
            let report = self
                .engine
                .edit(archive, &request, &ctx)
                .unwrap_or_else(|e| panic!("editing {name}: {e:?}"));
            assert_eq!(report.summary.files, std::slice::from_ref(&path));
            assert_all_done(&ctx, true);

            tree.remove("random.bin").unwrap();
            let text = tree.remove("text.txt").unwrap();
            tree.insert("moved/text two.txt".into(), text);
            tree.insert("one.bin".into(), (FILE, b"replaced".to_vec()));
            tree.insert("새 파일.txt".into(), (FILE, b"added".to_vec()));
            tree.insert("new folder".into(), (DIR, Vec::new()));
            if folder_renamed {
                let old: Vec<_> = tree
                    .keys()
                    .filter(|k| k.starts_with("한글 폴더/"))
                    .cloned()
                    .collect();
                for key in old {
                    let value = tree.remove(&key).unwrap();
                    tree.insert(key.replacen("한글 폴더", "renamed", 1), value);
                }
            }
            self.verify(&path, password, &tree);
            let archive = self.open(&path, password);
            let mut files = archive.entries().iter().filter(|e| e.size != Some(0));
            assert!(
                password.is_none() || files.all(|e| e.encrypted || !e.is_file()),
                "{name}: not everything is encrypted any more"
            );
        }
    }

    /// Taking over compressed data: all of it, a part, from and into volumes.
    pub fn raw_copies(&self) {
        let whole = CreateOptions::default();
        let split = CreateOptions {
            volume_size: Some(VOLUME_SIZE),
            ..CreateOptions::default()
        };
        let mut variants = self.variants();
        if self.caps.volumes {
            variants.push(Variant {
                name: "split".into(),
                options: split.clone(),
                password: None,
            });
        }
        for variant in variants {
            let (_, tree, summary) = self.create(&variant.name, &variant.options);
            let archive = (&*summary.files[0], &tree);
            self.copy_raw(&variant, archive, &whole, |_| true);
            if self.caps.multiple_entries {
                self.copy_raw(&variant, archive, &whole, |index| index % 2 == 0);
            }
            if self.caps.volumes {
                self.copy_raw(&variant, archive, &split, |_| true);
            }
        }
    }

    fn copy_raw(
        &self,
        variant: &Variant,
        (path, tree): (&Path, &Tree),
        options: &CreateOptions,
        chosen: impl Fn(usize) -> bool,
    ) {
        let Variant { name, password, .. } = variant;
        // Encrypted data can be taken over by somebody who cannot read it, unless
        // it shares a block with something that is to go.
        let mut attempts = vec![None, *password];
        if variant.options.encrypt_names {
            attempts.remove(0);
        }
        for (attempt, known) in attempts.into_iter().enumerate() {
            let opened = self
                .engine
                .open(path, &open_options(known), &Ctx::default());
            let mut archive = match opened {
                // Some formats have to encrypt the names along with everything else.
                Err(e) if e.code() == ErrorCode::PasswordRequired && attempt == 0 => continue,
                opened => opened.unwrap_or_else(|e| panic!("opening {name}: {e:?}")),
            };
            let old = archive.entries().to_vec();
            let selection: Selection = (0..old.len()).filter(|&i| chosen(i)).collect();
            let count = old.iter().filter(|e| selection.contains(e.index)).count();
            let folder = tempfile::tempdir_in(self.dir.path()).unwrap();
            let output = folder
                .path()
                .join(self.archive_path("copy").file_name().unwrap());
            let request = RepackRequest {
                output,
                format: Some(self.format.id.into()),
                selection: selection.clone(),
                options: options.clone(),
                raw: true,
                ..RepackRequest::default()
            };
            let ctx = Ctx::default();
            let summary = match self.engine.repack(&mut archive, &request, &ctx) {
                Ok(report) => report.summary,
                Err(e) if e.code() == ErrorCode::PasswordRequired && attempt == 0 => continue,
                Err(e) => panic!("copying {name}: {e:?}"),
            };
            let has_sizes = old.iter().all(|e| e.size.is_some() || !e.is_file());
            assert_all_done(&ctx, has_sizes);
            assert_eq!(summary.entries, count as u64, "{name}: number of entries");

            let mut copy = self.open(&summary.files[0], *password);
            let new = read_all(copy.reader(), &Selection::All);
            let kept = |path: &String| {
                let mut entries = old.iter().filter(|e| e.path == *path);
                !self.caps.multiple_entries || entries.any(|e| selection.contains(e.index))
            };
            let expected = tree.iter().filter(|(path, _)| kept(path));
            let expected: Tree = expected.map(|(p, v)| (p.clone(), v.clone())).collect();
            let without_name = |entry: &Entry| (entry.meta.clone(), entry.size, entry.encrypted);
            for (entry, _) in new.values().filter(|_| self.caps.multiple_entries) {
                let original = old.iter().find(|e| e.path == entry.path).unwrap();
                // Some formats need the folder of a file, whether it was chosen or not.
                if entry.is_dir() && !selection.contains(original.index) {
                    continue;
                }
                assert_eq!(
                    without_name(entry),
                    without_name(original),
                    "{name}: {} is not the same any more",
                    entry.path
                );
            }
            self.compare(new.into_values(), &expected);
            return;
        }
        panic!("{name} cannot be copied");
    }
}
