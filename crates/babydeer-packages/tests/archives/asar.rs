use babydeer_core::{Ctx, EntryKind, ErrorCode, format::OpenOptions, testing::mutate};

use super::{engine, fixture, fixture_path, open, read_all, unpack};

/// Replace a part of the list by something of the same length.
fn changed(from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut data = fixture("asar/app.asar");
    let mut windows = data.windows(from.len());
    let at = windows.position(|w| w == from.as_bytes()).unwrap();
    data[at..at + to.len()].copy_from_slice(to.as_bytes());
    data
}

#[test]
fn an_application() {
    let files = unpack("asar/app.asar");
    let names: Vec<&str> = files.iter().map(|(name, _)| &name[..]).collect();
    let expected = [
        "a folder",
        "a folder/deep",
        "empty",
        "lib",
        "lib/current",
        "lib/native",
        "lib/native/thing.node",
        "lib/start.js",
        "main.js",
        "package.json",
        "run.sh",
        "소나무",
        "소나무/나무.txt",
    ];
    assert_eq!(names, expected);
    let content = |name| &files.iter().find(|(n, _)| n == name).unwrap().1[..];
    assert_eq!(content("lib/native/thing.node"), b"not really a library\n");
    assert_eq!(content("run.sh"), b"#!/bin/sh\necho hi\n");
    assert_eq!(content("소나무/나무.txt"), "소나무\n".as_bytes());

    let path = fixture_path("asar/app.asar");
    let archive = engine().open(&path, &OpenOptions::default(), &Ctx::default());
    let archive = archive.unwrap();
    assert_eq!(archive.format().id, "asar");
    let find = |name| archive.entries().iter().find(|e| e.path == name).unwrap();
    let is_link = |name, to: &str| matches!(&find(name).meta.kind, EntryKind::Symlink { target } if target == to);
    assert!(is_link("lib/start.js", "../main.js"));
    assert!(is_link("lib/current", "native"));
    assert_eq!(find("run.sh").meta.unix_mode, Some(0o755));
    assert_eq!(find("main.js").meta.unix_mode, Some(0o644));
}

#[test]
fn a_file_in_a_folder_that_is_missing() {
    let mut archive = open(fixture("asar/app.asar"), "app.asar", false).unwrap();
    for (entry, data) in read_all(&mut archive) {
        match &entry.path[..] {
            "lib/native/thing.node" => {
                assert_eq!(data.unwrap_err().code(), ErrorCode::MissingVolume);
            }
            _ => assert!(data.is_ok(), "{}", entry.path),
        }
    }
}

/// Only files in the folder of the archive are read, whatever the list says.
#[test]
fn files_somewhere_else_are_not_read() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("x.asar.unpacked")).unwrap();
    std::fs::write(folder.path().join("secret.txt"), "not for you, ever\n!!!").unwrap();
    let path = folder.path().join("x.asar");
    let mut data = changed("\"native\":{", "\"..\":{    ");
    let at = data.windows(10).position(|w| w == b"thing.node").unwrap();
    data[at..at + 10].copy_from_slice(b"secret.txt");
    // `lib/../secret.txt` is still inside, but nobody needs such names.
    std::fs::write(&path, data).unwrap();
    let mut archive = engine()
        .open(&path, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    let all = read_all(&mut archive);
    let (_, data) = all
        .iter()
        .find(|(e, _)| e.path.ends_with("secret.txt"))
        .unwrap();
    assert_eq!(data.as_ref().unwrap_err().code(), ErrorCode::UnsafePath);
}

/// Libraries are signed after the archive has been made, which makes them longer. Whether
/// they are programs is not in the list either.
#[test]
fn files_next_to_the_archive_that_were_signed() {
    let folder = tempfile::tempdir().unwrap();
    let inside = folder.path().join("app.asar.unpacked/lib/native");
    std::fs::create_dir_all(&inside).unwrap();
    let file = inside.join("thing.node");
    let content = b"not really a library\nbut signed";
    std::fs::write(&file, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o750)).unwrap();
    }
    let path = folder.path().join("app.asar");
    std::fs::write(&path, fixture("asar/app.asar")).unwrap();
    let mut archive = engine()
        .open(&path, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    let all = read_all(&mut archive);
    let (entry, data) = all.iter().find(|(e, _)| e.path.ends_with(".node")).unwrap();
    assert_eq!(data.as_ref().unwrap(), content);
    assert_eq!(entry.size, Some(content.len() as u64));
    if cfg!(unix) {
        assert_eq!(entry.meta.unix_mode, Some(0o755));
    }

    // One of the same length should be the same.
    std::fs::write(&file, "not really a library?").unwrap();
    let mut archive = engine()
        .open(&path, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    let all = read_all(&mut archive);
    let (_, data) = all.iter().find(|(e, _)| e.path.ends_with(".node")).unwrap();
    let error = data.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::ChecksumMismatch);
}

#[cfg(unix)]
#[test]
fn links_do_not_lead_out_of_the_folder() {
    let folder = tempfile::tempdir().unwrap();
    let inside = folder.path().join("app.asar.unpacked/lib/native");
    std::fs::create_dir_all(&inside).unwrap();
    let secret = folder.path().join("secret.txt");
    std::fs::write(&secret, "not really a library\n").unwrap();
    std::os::unix::fs::symlink(&secret, inside.join("thing.node")).unwrap();
    let path = folder.path().join("app.asar");
    std::fs::write(&path, fixture("asar/app.asar")).unwrap();
    let mut archive = engine()
        .open(&path, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    let all = read_all(&mut archive);
    let (_, data) = all.iter().find(|(e, _)| e.path.ends_with(".node")).unwrap();
    assert_eq!(data.as_ref().unwrap_err().code(), ErrorCode::UnsafePath);
}

#[test]
fn damage_is_noticed() {
    let mut data = fixture("asar/app.asar");
    let at = data.windows(5).rposition(|w| w == b"hello").unwrap();
    data[at] = b'J';
    let mut archive = open(data.clone(), "app.asar", false).unwrap();
    let all = read_all(&mut archive);
    let (_, main) = all.iter().find(|(e, _)| e.path == "main.js").unwrap();
    assert_eq!(
        main.as_ref().unwrap_err().code(),
        ErrorCode::ChecksumMismatch
    );

    data.truncate(at);
    let mut archive = open(data.clone(), "app.asar", false).unwrap();
    let all = read_all(&mut archive);
    let (_, main) = all.iter().find(|(e, _)| e.path == "main.js").unwrap();
    assert_eq!(main.as_ref().unwrap_err().code(), ErrorCode::Truncated);

    let damaged = changed("\"size\":22", "\"size\":-2");
    let error = open(damaged.clone(), "app.asar", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    let archive = open(damaged, "app.asar", true).unwrap();
    assert!(archive.info().damaged);
    assert_eq!(archive.entries().len(), 12);
}

fn with_list(list: &str) -> Vec<u8> {
    let len = list.len() as u32;
    let mut data: Vec<u8> = [4, len + 8, len + 4, len]
        .iter()
        .flat_map(|number: &u32| number.to_le_bytes())
        .collect();
    data.extend(list.as_bytes());
    data
}

/// Nothing depends on the order of the fields, and unknown ones do no harm.
#[test]
fn unusual_lists() {
    let list = r#"{"x":[{"files":1}],"files":{"a":{"unpacked":true,"files":{"b":{"offset":0,
        "size":0,"integrity":null,"files2":{"c":[]}}},"files":{}},"l":{"link":"a/b","size":7}}}"#;
    let archive = open(with_list(list), "app.asar", false).unwrap();
    let names: Vec<&str> = archive.entries().iter().map(|e| &e.path[..]).collect();
    assert_eq!(names, ["a", "a/b", "l"]);

    for list in [
        r#"{"a":{}}"#,
        r#"{"files":[]}"#,
        "{",
        r#"{"files":{"a":{"size":1}}}"#,
    ] {
        let error = open(with_list(list), "app.asar", false).err().unwrap();
        assert_eq!(error.code(), ErrorCode::Corrupt, "{list}");
    }
}

/// What comes before the damage can still be used.
#[test]
fn a_list_that_breaks_off() {
    let list = r#"{"files":{"a":{"size":0,"offset":"0"},"b":{"files":{"c":{"si\u0000"#;
    assert!(open(with_list(list), "app.asar", false).is_err());
    let archive = open(with_list(list), "app.asar", true).unwrap();
    assert!(archive.info().damaged);
    let names: Vec<&str> = archive.entries().iter().map(|e| &e.path[..]).collect();
    assert_eq!(names, ["a", "b"]);
}

#[test]
fn hostile_input() {
    mutate(&engine(), &fixture("asar/app.asar"), "app.asar", 400);
}
