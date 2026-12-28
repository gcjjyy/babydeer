//! What can be chosen when an archive is created.

use super::*;
use crate::output::Output;

impl Conformance {
    /// Every method at its lowest, default and highest level.
    pub fn methods_and_levels(&self) {
        for method in self.caps.methods {
            let mut levels = vec![0, 1, 5, 9];
            if !method.levels {
                levels = vec![5];
            }
            for level in levels {
                let options = CreateOptions {
                    method: Some(method.id.to_owned()),
                    level,
                    ..CreateOptions::default()
                };
                let name = format!("method-{}-{level}", method.id);
                let (path, tree, _) = self.create(&name, &options);
                self.verify(&path, None, &tree);
            }
        }
    }

    /// Whoever chooses a password that other programs may not accept is told so.
    pub fn passwords_in_all_scripts(&self) {
        assert!(!self.caps.encryption.is_empty(), "format cannot encrypt");
        for (n, password) in ["Password 1!", "비밀번호", "пароль", "密码"]
            .into_iter()
            .enumerate()
        {
            let options = CreateOptions {
                password: Some(Password::new(password)),
                ..CreateOptions::default()
            };
            let ctx = Ctx::default();
            let path = self.archive_path(&format!("password-{n}"));
            let (tree, _) = self.create_at(&path, &options, &ctx);
            self.verify(&path, Some(password), &tree);
            let is_warned = ctx
                .warnings()
                .iter()
                .any(|w| w.code == "password_not_ascii");
            let expected = self.caps.ascii_passwords && !password.is_ascii();
            assert_eq!(is_warned, expected, "{password}");
        }
    }

    /// Each encryption scheme: right, wrong and missing password.
    pub fn encryption(&self) {
        assert!(!self.caps.encryption.is_empty(), "format cannot encrypt");
        let mut variants = self.variants();
        variants.retain(|variant| variant.password.is_some());
        for variant in variants {
            let Variant { name, options, .. } = &variant;
            let (path, tree, _) = self.create(name, options);
            self.verify(&path, variant.password, &tree);
            for (password, code) in [
                (Some("wrong"), ErrorCode::WrongPassword),
                (None, ErrorCode::PasswordRequired),
            ] {
                self.expect_locked(&path, password, code, options.encrypt_names);
            }
            if options.encrypt_names {
                let raw = fs::read(&path).unwrap();
                let needle = b"no_extension";
                assert!(
                    !raw.windows(needle.len()).any(|w| w == needle),
                    "{name}: a file name is readable"
                );
            }
        }
    }

    fn expect_locked(&self, path: &Path, password: Option<&str>, code: ErrorCode, names: bool) {
        let ctx = Ctx::default();
        let opened = self.engine.open(path, &open_options(password), &ctx);
        if names {
            assert_eq!(
                opened.unwrap_err().code(),
                code,
                "opening with {password:?}"
            );
            return;
        }
        // Some formats have to encrypt the names along with everything else.
        let mut archive = match opened {
            Err(e) if self.caps.encrypt_names && e.code() == code => return,
            opened => opened.unwrap(),
        };
        assert!(archive.info().encrypted, "not reported as encrypted");
        let mut failures = 0;
        let mut files = 0;
        archive
            .read_entries(
                &Selection::All,
                &ctx,
                &mut |entry: &Entry, data: &mut dyn Read| {
                    if entry.is_file() && entry.size != Some(0) {
                        files += 1;
                        if let Err(e) = data.read_to_end(&mut Vec::new()) {
                            let e = Error::from(e);
                            // Weak legacy ciphers let one in 256 wrong passwords
                            // pass the first check; the checksum catches those.
                            assert!(
                                e.code() == code
                                    || (password.is_some()
                                        && matches!(
                                            e.code(),
                                            ErrorCode::Corrupt
                                                | ErrorCode::ChecksumMismatch
                                                | ErrorCode::Truncated
                                        )),
                                "{}: {e:?} instead of {code}",
                                entry.path
                            );
                            failures += 1;
                        }
                    }
                    Ok(Flow::Continue)
                },
            )
            .unwrap();
        assert_eq!(failures, files, "decrypted with {password:?}");
    }

    /// Splitting into volumes, opening through any part, missing parts.
    pub fn volumes(&self) {
        assert!(self.caps.volumes, "format cannot split");
        let options = CreateOptions {
            volume_size: Some(VOLUME_SIZE),
            ..CreateOptions::default()
        };
        let (path, tree, summary) = self.create("split", &options);
        assert!(summary.files.len() > 2, "{:?}", summary.files);
        for file in &summary.files {
            assert!(fs::metadata(file).unwrap().len() <= VOLUME_SIZE, "{file:?}");
        }
        assert!(
            summary.files.contains(&path) || !path.exists(),
            "unexpected leftover {path:?}"
        );
        self.verify(&summary.files[0], None, &tree);
        self.verify(&summary.files[1], None, &tree);
        self.verify(summary.files.last().unwrap(), None, &tree);
        let archive = self.open(&summary.files[0], None);
        assert_eq!(archive.info().volumes.len(), summary.files.len());
        drop(archive);

        // Somebody has not downloaded all of them.
        let ctx = Ctx::default();
        let last = summary.files.last().unwrap();
        for missing in [last, &summary.files[1]] {
            fs::remove_file(missing).unwrap();
            let result = self
                .engine
                .open(&summary.files[0], &OpenOptions::default(), &ctx)
                .and_then(|mut a| a.test(&Selection::All, &ctx));
            let codes: Vec<_> = match result {
                Err(e) => vec![e.code()],
                Ok(report) => {
                    let end = report.stopped_by.iter().map(Error::code);
                    report.failures.iter().map(|f| f.code).chain(end).collect()
                }
            };
            // Nothing in these files says where they end.
            let is_unnoticed = self.format.id == "z" && missing == last;
            assert!(
                is_unnoticed || codes.contains(&ErrorCode::MissingVolume),
                "without {missing:?}: {codes:?}"
            );
        }
    }

    /// A program in front of the archive, which moves everything in the file. It
    /// cannot be in the first volume if the last one gets the chosen name.
    pub fn self_extracting(&self) {
        let program = [b"MZ".to_vec(), Rng(3).bytes(9_000)].concat();
        let mut cases: Vec<_> = self.variants().into_iter().map(|v| (v, None)).collect();
        let path = self.archive_path("refused program");
        let options = CreateOptions {
            stub: Some(Arc::new(program.clone())),
            volume_size: Some(VOLUME_SIZE),
            ..CreateOptions::default()
        };
        let handler = self.engine.writable_format(&path, Some(self.format.id));
        let is_last = Output::naming_for(handler.unwrap().0, &options)(&path, 1, 2) == path;
        if self.caps.volumes && !is_last {
            // Not every other option can be combined with volumes.
            cases.extend(
                self.variants()
                    .into_iter()
                    .take(1)
                    .map(|v| (v, Some(VOLUME_SIZE))),
            );
        } else if self.caps.volumes {
            let entry = new_file("x", EntryData::Bytes(vec![1]));
            let refused = self.write(&path, &options, [entry], &Ctx::default());
            assert_eq!(refused.unwrap_err().code(), ErrorCode::UnsupportedOperation);
        }
        for (variant, volume_size) in cases {
            let password = variant.password;
            let options = CreateOptions {
                stub: Some(Arc::new(program.clone())),
                volume_size,
                ..variant.options
            };
            let name = format!("{} program in {volume_size:?}", variant.name);
            // Archives that look like noise from the first byte on cannot be found
            // behind a program.
            if password.is_some() {
                let probe = self.archive_path("encrypted program");
                let entry = new_file("x", EntryData::Bytes(vec![1]));
                match self.write(&probe, &options, [entry], &Ctx::default()) {
                    Err(e) if e.code() == ErrorCode::UnsupportedOperation => continue,
                    result => drop(result.unwrap()),
                }
                fs::remove_file(&probe).unwrap();
            }
            let (_, tree, summary) = self.create(&name, &options);
            let first = &summary.files[0];
            assert!(fs::read(first).unwrap().starts_with(&program), "{name}");
            self.verify(first, password, &tree);
            let archive = self.open(first, password);
            assert_eq!(archive.info().sfx_offset, program.len() as u64, "{name}");
            assert_eq!(volume_size.is_some(), summary.files.len() > 1);
        }
    }

    /// Solid and non-solid archives.
    pub fn solid(&self) {
        assert!(self.caps.solid, "format has no solid mode");
        for solid in [false, true] {
            let options = CreateOptions {
                solid: Some(solid),
                ..CreateOptions::default()
            };
            let (path, tree, _) = self.create(&format!("solid-{solid}"), &options);
            self.verify(&path, None, &tree);
        }
    }

    pub fn comment(&self) {
        assert!(self.caps.comment, "format has no comments");
        let options = CreateOptions {
            comment: Some("첫 줄\nsecond line".into()),
            ..CreateOptions::default()
        };
        let (path, tree, _) = self.create("comment", &options);
        self.verify(&path, None, &tree);
        let comment = self.open(&path, None).info().comment;
        let comment = comment.expect("comment got lost");
        assert_eq!(comment.replace("\r\n", "\n"), "첫 줄\nsecond line");
    }
}
