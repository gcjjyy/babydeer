//! What happens to the files on disk when archives are written: replacing old
//! ones, splitting, obstacles, and failures half way.

use std::{
    collections::BTreeMap,
    fs,
    io::{Seek, SeekFrom, Write},
    path::Path,
    sync::Arc,
};

use babydeer_core::{
    Ctx, Error, ErrorCode,
    format::{OpenOptions, numbered_volume_name},
    ops::CreateRequest,
    output::{MIN_VOLUME_SIZE, Output, VolumeNaming},
    source::SharedSource,
    testing::{Rng, TestBox},
    writer::CreateOptions,
};

const VOLUME: usize = MIN_VOLUME_SIZE as usize;

/// `x.bin.001`, `x.bin.002`, ...
fn numbered() -> VolumeNaming {
    Arc::new(|path, index, _| numbered_volume_name(path, index))
}

/// `x.z01`, `x.z02`, ..., `x.bin`: the last volume has the plain name.
fn zip_like() -> VolumeNaming {
    Arc::new(|path, index, count| {
        if index + 1 == count {
            path.to_path_buf()
        } else {
            path.with_extension(format!("z{:02}", index + 1))
        }
    })
}

/// File names in a folder, each with its length and the byte it is filled with.
fn files(dir: &Path) -> BTreeMap<String, (usize, Option<char>)> {
    fs::read_dir(dir)
        .unwrap()
        .map(|item| {
            let item = item.unwrap();
            let name = item.file_name().into_string().unwrap();
            let data = fs::read(item.path()).unwrap_or_default();
            let first = data.first().filter(|&f| data.iter().all(|b| b == f));
            (name, (data.len(), first.map(|&b| b.into())))
        })
        .collect()
}

fn names(dir: &Path) -> Vec<String> {
    files(dir).into_keys().collect()
}

/// Write an archive that fills `volumes` volumes with `fill`.
fn write(
    path: &Path,
    volumes: usize,
    fill: u8,
    naming: &VolumeNaming,
    overwrite: bool,
) -> babydeer_core::Result<Vec<String>> {
    let size = (volumes > 0).then_some(MIN_VOLUME_SIZE);
    let mut output = Output::create(path, size, overwrite, Arc::clone(naming))?;
    let len = if volumes == 0 {
        10
    } else {
        VOLUME * volumes - 10
    };
    output.write_all(&vec![fill; len])?;
    let written = output.commit()?;
    Ok(written
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect())
}

/// 0 volumes stand for an archive in one piece, 1 for a split one that is so
/// small that it keeps its plain name.
#[test]
fn a_new_archive_replaces_all_of_the_old_one() {
    let steps = [(5, 2), (2, 5), (4, 1), (1, 4), (0, 3), (0, 0)];
    for naming in [numbered(), zip_like()] {
        for (old, new) in steps {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("x.bin");
            write(&path, old, b'o', &naming, false).unwrap();
            let e = write(&path, new, b'n', &naming, false).unwrap_err();
            assert_eq!(e.code(), ErrorCode::AlreadyExists, "{old} -> {new}");

            let written = write(&path, new, b'n', &naming, true).unwrap();
            let on_disk = files(dir.path());
            let mut expected = written.clone();
            expected.sort();
            assert!(on_disk.keys().eq(&expected), "{old} -> {new}: {on_disk:?}");
            for (name, (_, fill)) in on_disk {
                assert_eq!(fill, Some('n'), "{name} is an old one");
            }
        }
    }
}

/// Somebody who saves `x.bin` was never asked about `x.bin.001`, which is
/// another complete archive.
#[test]
fn an_archive_in_one_piece_leaves_volumes_of_others_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.bin");
    write(&path, 2, b'o', &numbered(), false).unwrap();
    write(&path, 0, b'n', &numbered(), false).unwrap();
    write(&path, 0, b'm', &numbered(), true).unwrap();
    assert_eq!(names(dir.path()), ["x.bin", "x.bin.001", "x.bin.002"]);
}

/// A reader takes any volume that is not far behind the last one for a sign that
/// one in between is missing.
#[test]
fn stray_volumes_are_noticed_as_early_as_possible() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.bin");
    let stray = dir.path().join("x.bin.003");
    fs::write(&stray, b"old").unwrap();
    let e = Output::create(&path, Some(MIN_VOLUME_SIZE), false, numbered()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::AlreadyExists);
    assert_eq!(e.path(), Some(&*stray));

    // This one is far away at first, but the new archive gets close to it.
    let far = dir.path().join("x.bin.020");
    fs::rename(&stray, &far).unwrap();
    let mut output = Output::create(&path, Some(MIN_VOLUME_SIZE), false, numbered()).unwrap();
    let mut volumes = 0;
    let e = loop {
        match output.write_all(&vec![0; VOLUME]) {
            Ok(()) => volumes += 1,
            Err(e) => break babydeer_core::Error::from(e),
        }
    };
    assert_eq!(e.code(), ErrorCode::AlreadyExists);
    assert_eq!(e.path(), Some(&*far));
    assert!((5..=12).contains(&volumes), "noticed after {volumes}");
    drop(output);
    assert_eq!(names(dir.path()), ["x.bin.020"]);

    write(&path, 11, b'n', &numbered(), true).unwrap();
    assert!(!far.exists());
}

#[test]
fn only_files_are_ever_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.bin");
    fs::create_dir(&path).unwrap();
    for volume_size in [None, Some(MIN_VOLUME_SIZE)] {
        for overwrite in [false, true] {
            let e = Output::create(&path, volume_size, overwrite, numbered()).unwrap_err();
            assert_eq!(e.code(), ErrorCode::AlreadyExists);
            assert_eq!(e.path(), Some(&*path));
        }
    }
    fs::remove_dir(&path).unwrap();
    fs::create_dir(dir.path().join("x.bin.002")).unwrap();
    assert!(Output::create(&path, Some(MIN_VOLUME_SIZE), true, numbered()).is_err());
    assert!(Output::create(&path, None, true, numbered()).is_ok());
}

#[cfg(unix)]
#[test]
fn an_archive_behind_a_link_is_replaced_where_it_is() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let (real, link) = (dir.path().join("real"), dir.path().join("x.bin"));
    fs::create_dir(&real).unwrap();
    symlink("real/data.bin", &link).unwrap();

    // The link leads nowhere yet, but its name is taken.
    for overwrite in [false, true] {
        assert!(Output::create(&link, None, overwrite, numbered()).is_err());
    }

    fs::write(real.join("data.bin"), b"old").unwrap();
    assert!(Output::create(&link, None, false, numbered()).is_err());
    write(&link, 0, b'n', &numbered(), true).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(fs::read(real.join("data.bin")).unwrap(), [b'n'; 10]);
    assert_eq!(names(&real), ["data.bin"]);
}

/// The third volume cannot get its name, because its folder does not exist.
#[test]
fn a_failure_half_way_brings_the_old_volumes_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.bin");
    write(&path, 4, b'o', &numbered(), false).unwrap();
    let before = files(dir.path());

    let naming: VolumeNaming = Arc::new(|path, index, _| match index {
        2 => path.with_file_name("missing/x.bin.003"),
        _ => numbered_volume_name(path, index),
    });
    let e = write(&path, 3, b'n', &naming, true).unwrap_err();
    assert_eq!(e.code(), ErrorCode::NotFound);

    // The new archive is complete, so it is not thrown away, and the message
    // tells where it is.
    let mut after = files(dir.path());
    let kept: Vec<_> = after
        .extract_if(.., |name, _| !before.contains_key(name))
        .collect();
    assert_eq!(after, before);
    let mut sizes: Vec<_> = kept.iter().map(|(_, content)| *content).collect();
    sizes.sort();
    let full = (VOLUME, Some('n'));
    assert_eq!(sizes, [(VOLUME - 10, Some('n')), full, full]);
    assert!(
        kept.iter().any(|(name, _)| e.message().contains(name)),
        "{e} does not name one of {kept:?}"
    );
}

/// Nothing may pretend that a write which failed has never happened.
#[cfg(unix)] // Windows does not move a folder with open files in it.
#[test]
fn a_failed_write_is_not_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("x.bin");
    let mut output = Output::create(&path, Some(MIN_VOLUME_SIZE), false, numbered()).unwrap();
    output.write_all(&vec![1; VOLUME]).unwrap();
    // As if a memory stick had been pulled out.
    let elsewhere = dir.path().join("elsewhere");
    fs::rename(&folder, &elsewhere).unwrap();
    output.write_all(b"second volume").unwrap_err();
    fs::rename(&elsewhere, &folder).unwrap();
    output.write_all(b"third").unwrap_err();
    output.commit().unwrap_err();
    assert!(!path.with_file_name("x.bin.001").exists());
}

/// `Output` must behave like one big file, however it is split.
#[test]
fn random_access_matches_a_simple_model() {
    let mut rng = Rng(7);
    for round in 0..12 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.bin");
        let split = (round % 3 != 0).then_some(MIN_VOLUME_SIZE + rng.below(5000) as u64);
        let mut output = Output::create(&path, split, false, numbered()).unwrap();
        let mut model: Vec<u8> = Vec::new();
        let mut pos = 0;
        for _ in 0..30 {
            if rng.below(3) == 0 {
                pos = rng.below(model.len() + 1);
                output.seek(SeekFrom::Start(pos as u64)).unwrap();
            }
            let len = rng.below(60_000);
            let data = rng.bytes(len);
            output.write_all(&data).unwrap();
            model.resize(model.len().max(pos + data.len()), 0);
            model[pos..pos + data.len()].copy_from_slice(&data);
            pos += data.len();
            assert_eq!(output.position(), pos as u64);
            assert_eq!(output.len(), model.len() as u64);
        }
        let written = output.commit().unwrap();
        let joined: Vec<u8> = written.iter().flat_map(|p| fs::read(p).unwrap()).collect();
        assert!(joined == model, "round {round}");
    }
}

#[test]
fn what_has_been_written_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.bin");
    let mut output = Output::create(&path, Some(MIN_VOLUME_SIZE), false, numbered()).unwrap();
    let data = Rng(3).bytes(2 * VOLUME + 1000);
    output.write_all(&data[..data.len() - 1]).unwrap();
    // All of the first volume and parts of its neighbours, and what is not on the disk yet.
    for (at, len) in [
        (0, 10),
        (VOLUME - 5, VOLUME + 10),
        (data.len() - 9, 8),
        (7, 0),
    ] {
        let mut found = vec![0; len];
        output.read_at(at as u64, &mut found).unwrap();
        assert!(found == data[at..at + len], "{len} bytes at {at}");
    }
    let error = output
        .read_at(data.len() as u64 - 5, &mut [0; 5])
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::Internal);
    // That was the fault of the caller, and writing goes on where it was.
    output.write_all(&data[data.len() - 1..]).unwrap();
    let names = output.commit().unwrap();
    let written: Vec<u8> = names
        .iter()
        .flat_map(|name| fs::read(name).unwrap())
        .collect();
    assert!(written == data);
}

fn split_backup(folder: &Path, overwrite: bool) -> CreateRequest {
    CreateRequest {
        output: folder.join("backup.tbox"),
        inputs: vec![folder.to_path_buf()],
        options: CreateOptions {
            volume_size: Some(MIN_VOLUME_SIZE),
            ..CreateOptions::default()
        },
        overwrite,
        ..CreateRequest::default()
    }
}

#[test]
fn a_split_backup_does_not_contain_the_one_before() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("data.bin"), Rng(1).bytes(200_000)).unwrap();
    let engine = TestBox::engine();
    let mut created = Vec::new();
    for round in 0..3 {
        let request = split_backup(dir.path(), round > 0);
        let report = engine.create_from_files(&request, &Ctx::default()).unwrap();
        created.push(report.summary.files.len());
    }
    assert_eq!(created, [4, 4, 4]);

    // Entirely different names that only look similar are data like any other.
    fs::write(dir.path().join("backup.tbox.old"), b"x").unwrap();
    let request = split_backup(dir.path(), true);
    engine.create_from_files(&request, &Ctx::default()).unwrap();
    let archive = engine
        .open(
            dir.path().join("backup.tbox.001"),
            &OpenOptions::default(),
            &Ctx::default(),
        )
        .unwrap();
    let stored: Vec<_> = archive.entries().iter().map(|e| e.name()).collect();
    assert_eq!(&stored[1..], ["backup.tbox.old", "data.bin"]);
}

/// A program in front of the archive moves everything in the files, but a format
/// must not have to know about it.
#[test]
fn self_extracting_archives() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("data.bin"), Rng(1).bytes(150_000)).unwrap();
    let program = [b"\x7fELF".to_vec(), Rng(2).bytes(9_000)].concat();
    let engine = TestBox::engine();
    for (name, volume_size, volumes) in [("whole", None, 1), ("split", Some(80_000), 2)] {
        let request = CreateRequest {
            output: dir.path().join(name),
            format: Some("testbox".into()),
            inputs: vec![dir.path().join("data.bin")],
            options: CreateOptions {
                volume_size,
                stub: Some(Arc::new(program.clone())),
                ..CreateOptions::default()
            },
            ..CreateRequest::default()
        };
        let summary = engine
            .create_from_files(&request, &Ctx::default())
            .unwrap()
            .summary;
        assert_eq!(summary.files.len(), volumes);
        let sizes = summary.files.iter().map(|f| fs::metadata(f).unwrap().len());
        assert_eq!(
            sizes.sum::<u64>(),
            program.len() as u64 + summary.output_bytes
        );
        assert!(fs::read(&summary.files[0]).unwrap().starts_with(&program));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&summary.files[0])
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, (mode & 0o444) >> 2);
        }

        let mut archive = engine
            .open(&summary.files[0], &OpenOptions::default(), &Ctx::default())
            .unwrap();
        assert_eq!(archive.info().sfx_offset, program.len() as u64);
        let (data, _) = archive.read_to_vec(0, u64::MAX, &Ctx::default()).unwrap();
        assert!(data == Rng(1).bytes(150_000));
    }
}

/// Whoever starts the file with the chosen name wants to see a program.
#[test]
fn the_last_volume_cannot_have_the_name_of_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.exe");
    let program: SharedSource = Arc::new(vec![b'p'; 1000]);
    let create = |volume_size| Output::create(&path, volume_size, false, zip_like()).unwrap();
    let volume_size = Some(MIN_VOLUME_SIZE + 1000);
    let mut output = create(volume_size);
    output.set_stub(&program).unwrap();
    let e = Error::from(output.write_all(b"data").unwrap_err());
    assert_eq!(e.code(), ErrorCode::UnsupportedOperation);
    assert!(output.commit().is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    // With other names the program is in the first one.
    let mut output = Output::create(&path, volume_size, false, numbered()).unwrap();
    output.set_stub(&program).unwrap();
    output.write_all(&vec![b'a'; VOLUME + 5]).unwrap();
    let files = output.commit().unwrap();
    assert_eq!(
        files,
        [1, 2].map(|n| dir.path().join(format!("x.exe.00{n}")))
    );
    assert!(fs::read(&files[0]).unwrap().starts_with(&[b'p'; 1000]));

    // There is only one.
    let mut output = create(None);
    output.set_stub(&program).unwrap();
    output.write_all(b"data").unwrap();
    assert_eq!(output.commit().unwrap(), [path]);
}

#[test]
fn positions_do_not_count_the_program_in_front() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.bin");
    let program: SharedSource = Arc::new(vec![b'p'; 1000]);

    // The first volume must have room for something besides the program.
    let mut output = Output::create(&path, Some(MIN_VOLUME_SIZE), false, numbered()).unwrap();
    assert!(output.set_stub(&program).is_err());
    drop(output);

    let size = MIN_VOLUME_SIZE + 1000;
    let mut output = Output::create(&path, Some(size), false, numbered()).unwrap();
    output.set_stub(&program).unwrap();
    assert_eq!((output.position(), output.len()), (0, 0));
    assert_eq!(output.volume_remaining(), Some(MIN_VOLUME_SIZE));
    output.write_all(&vec![b'a'; VOLUME + 5]).unwrap();
    assert_eq!((output.volume_index(), output.volume_position()), (1, 5));
    assert_eq!(output.position(), MIN_VOLUME_SIZE + 5);
    assert_eq!(output.volume_remaining(), Some(size - 5));
    // Headers are often completed at the end.
    output.seek(SeekFrom::Start(0)).unwrap();
    output.write_all(b"head").unwrap();
    assert!(output.set_stub(&program).is_err());

    let files = output.commit().unwrap();
    let first = fs::read(&files[0]).unwrap();
    assert_eq!(first.len() as u64, size);
    assert!(first[..1000].iter().all(|&b| b == b'p'));
    assert_eq!(&first[1000..1006], b"headaa");
}
