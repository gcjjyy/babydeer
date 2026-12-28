use babydeer_core::{ErrorCode, format::OpenOptions};

use super::{engine, fixture, fixture_path, helpers, open};

/// Paths, sizes and checksums of all files, in the order of their names.
fn sorted(archive: &mut babydeer_core::engine::Archive) -> Vec<(String, usize, u32)> {
    let mut contents = helpers::contents(archive);
    contents.sort();
    contents
}

fn expected() -> Vec<(String, usize, u32)> {
    let files = [
        ("docs", 0, 0),
        ("docs/a.txt", 10, crc32fast::hash(b"hello pea\n")),
        ("docs/empty", 0, 0),
        ("docs/nothing.txt", 0, 0),
        ("docs/sub", 0, 0),
        ("docs/sub/lines.txt", 2592, 0xc4b5_874c),
        (
            "docs/sub/한글 이름.txt",
            14,
            crc32fast::hash("한글 내용\n".as_bytes()),
        ),
    ];
    files
        .map(|(path, len, crc)| (path.to_owned(), len, crc))
        .to_vec()
}

#[test]
fn archives_of_all_systems_have_the_same_files() {
    for name in ["linux.pea", "windows.pea"] {
        let mut archive = helpers::open_fixture(&format!("pea/{name}"));
        assert_eq!(archive.info().format, "pea");
        assert_eq!(sorted(&mut archive), expected(), "{name}");
        let find = |path| archive.entries().iter().find(|entry| entry.path == path);
        let entry = find("docs/a.txt").unwrap();
        // The one is the time in UTC, the other one that on the wall.
        let modified = entry.meta.modified.unwrap();
        let zone = match name {
            "linux.pea" => jiff::tz::TimeZone::UTC,
            _ => jiff::tz::TimeZone::system(),
        };
        let modified = zone.to_datetime(modified).to_string();
        assert_eq!(modified, "2024-05-17T01:02:04");
        assert!(find("docs/empty").unwrap().is_dir());
        assert_eq!(
            find("docs/sub/lines.txt").unwrap().method.as_deref(),
            Some("Deflate")
        );
    }
}

#[test]
fn volumes_belong_together() {
    let options = OpenOptions::default();
    let volume = |number: u32| fixture_path(&format!("pea/volumes.{number:06}.pea"));
    for number in 1..=3 {
        let mut archive = engine()
            .open(volume(number), &options, &Default::default())
            .unwrap();
        assert_eq!(archive.info().volumes.len(), 3);
        assert_eq!(sorted(&mut archive), expected());
    }
    let folder = tempfile::tempdir().unwrap();
    let copy = |number: u32| folder.path().join(format!("X.{number:06}.PEA"));
    for number in [1, 3] {
        std::fs::copy(volume(number), copy(number)).unwrap();
    }
    let error = engine()
        .open(copy(1), &options, &Default::default())
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    assert_eq!(error.path(), Some(&*copy(2)));
}

/// `a.txt` with its checksum in every algorithm, as PeaZip writes it.
#[test]
fn all_checksums_are_verified() {
    let checksums = [
        (1, "6e0ccd3f"),
        (2, "1a4965e2"),
        (3, "046bfe0adb8b166b"),
        (16, "abb5351814bb2cc76d2a0ce7042f7263"),
        (18, "69b10b0dc27e6643b6c4a73a89db27f208c322b7"),
        (
            19,
            "971238f18212d9e4b44de4dca133e0d5a61752df30c9e002b844f0e6cdac0456",
        ),
        (
            20,
            "d1de1cad7216e5341042ccdb381bc86dadd72aed1209063917bc1f361465cce87954d27d792557e844bdc1b0ed7796a1025616f6b2d6737be3564cd4298db66f",
        ),
        (
            22,
            "7ea944adc8a3e76c3d53b81b81ec2c8c662f25c9ea1cd546fd7b5af0392619a2",
        ),
        (
            23,
            "1bd10d6116fdff467166d7a10811834240c371fe5da9c957952e4bf1338077ece52b8bc4641a965b1f170e282bf696870fb82f780aa3a651ac886c17d7c0c658",
        ),
    ];
    for (algorithm, checksum) in checksums {
        let digits = checksum.as_bytes().chunks(2);
        let checksum =
            digits.map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap());
        let mut archive = b"\xea\x01\x06\0\0\x33\x30\x01\x21\0\0\0POD\0\0\0\0".to_vec();
        archive.push(algorithm);
        archive.extend(b"\x13\0/tmp/data/one/a.txt\x8c\xac\x46\x66\x20\0\0\0");
        archive.extend(b"\x0a\0\0\0\0\0\0\0hello pea\n");
        archive.extend(checksum);
        archive.extend(b"\0\0EOA\0");
        let read = |archive: Vec<u8>| {
            let mut archive = open(archive, "x.pea", false).unwrap();
            super::read_all(&mut archive).remove(0)
        };
        let (entry, content) = read(archive.clone());
        assert_eq!(entry.path, "a.txt");
        assert_eq!(content.unwrap(), b"hello pea\n", "{algorithm}");
        let at = archive
            .windows(5)
            .position(|part| part == b"hello")
            .unwrap();
        archive[at] ^= 1;
        let error = read(archive).1.unwrap_err();
        assert_eq!(error.code(), ErrorCode::ChecksumMismatch, "{algorithm}");
    }
}

/// If only the archive as a whole has a checksum, it is verified before a file is read.
#[test]
fn a_checksum_of_the_whole_archive_is_verified() {
    let data = fixture("pea/stream.pea");
    let mut archive = open(data.clone(), "x.pea", false).unwrap();
    let paths = ["a.txt", "sub", "sub/lines.txt", "sub/한글 이름.txt"];
    assert!(sorted(&mut archive).iter().map(|file| &file.0).eq(paths));

    let mut damaged = data;
    let at = damaged
        .windows(5)
        .position(|part| part == b"hello")
        .unwrap();
    damaged[at] ^= 1;
    let mut archive = open(damaged.clone(), "x.pea", false).unwrap();
    for (entry, content) in super::read_all(&mut archive) {
        assert_eq!(content.is_err(), entry.is_file(), "{}", entry.path);
    }
    // Whoever wants to save what is left gets the files, and hears of the damage.
    let mut archive = open(damaged, "x.pea", true).unwrap();
    assert!(archive.info().damaged);
    let contents = super::read_all(&mut archive);
    assert!(contents.iter().all(|(_, content)| content.is_ok()));
}

#[test]
fn encrypted_archives_are_refused_by_name() {
    let error = open(fixture("pea/encrypted.pea"), "x.pea", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
    assert!(error.message().contains("encrypted"));
}

#[test]
fn damage_is_noticed_and_does_no_harm() {
    let data = fixture("pea/linux.pea");
    let good = sorted(&mut open(data.clone(), "x.pea", false).unwrap());
    for at in 0..data.len() {
        let mut damaged = data.clone();
        damaged[at] ^= 1;
        let Ok(mut archive) = open(damaged, "x.pea", false) else {
            continue;
        };
        for (entry, content) in super::read_all(&mut archive) {
            let Ok(content) = content else {
                continue;
            };
            // A damaged path changes the folder that all of them have in common.
            let is_good = good.iter().any(|(path, len, crc)| {
                let is_same = (*len, *crc) == (content.len(), crc32fast::hash(&content));
                is_same && entry.path.ends_with(path)
            });
            // Without a checksum: the system and the encoding of names.
            assert!(is_good || at < 20, "{at}: {}", entry.path);
        }
    }
    // Cut off, everything in front is still there.
    let cut = data[..data.len() - 60].to_vec();
    assert_eq!(
        open(cut.clone(), "x.pea", false).unwrap_err().code(),
        ErrorCode::Truncated
    );
    let mut archive = open(cut, "x.pea", true).unwrap();
    assert!(archive.info().damaged);
    assert!(helpers::contents(&mut archive).len() >= 5);
    for name in ["linux.pea", "windows.pea", "stream.pea"] {
        helpers::mutate(&format!("pea/{name}"), 600);
    }
}
