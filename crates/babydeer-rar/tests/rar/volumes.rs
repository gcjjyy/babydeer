//! Archives that consist of several files.

use babydeer_core::ErrorCode::{Corrupt, MissingVolume, Truncated};
use tempfile::TempDir;

use super::*;

const SETS: [&str; 6] = [
    "rar2-volumes",
    "rar4-hidden",
    "rar4-volumes",
    "rar5-hidden",
    "rar5-stdin",
    "rar5-volumes",
];

/// The files of a set in their order.
fn volumes(set: &str) -> Vec<String> {
    let files = fs::read_dir(fixture("")).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let belongs = |name: &String| name.strip_prefix(set).is_some_and(|e| e.starts_with('.'));
    let mut names: Vec<String> = names.filter(belongs).collect();
    // `.rar` comes before `.r00`.
    names.sort_by_key(|name| (!name.ends_with(".rar"), name.clone()));
    names
}

/// Copies of all volumes except one.
fn without(names: &[String], missing: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in names.iter().filter(|name| *name != missing) {
        fs::copy(fixture(name), dir.path().join(name)).unwrap();
    }
    dir
}

#[test]
fn any_part_opens_the_whole_set() {
    for set in SETS {
        let names = volumes(set);
        for name in &names {
            let mut archive = open(&fixture(name));
            let found = archive.info().volumes;
            let found = found
                .iter()
                .map(|v| v.file_name().unwrap().to_str().unwrap());
            assert!(found.eq(names.iter()));
            let all = archive.entries().len();
            assert_eq!(intact(&read_all(&mut archive)).len(), all, "{name}");
        }
    }
}

#[test]
fn a_missing_volume_is_named() {
    for set in SETS {
        let names = volumes(set);
        for missing in &names {
            let dir = without(&names, missing);
            for name in names.iter().filter(|name| *name != missing) {
                let result = try_open(&dir.path().join(name), &with_password(PASSWORD));
                let error = result.unwrap_err();
                assert_eq!(error.code(), MissingVolume, "{name} without {missing}");
                assert_eq!(error.path(), Some(&*dir.path().join(missing)));
            }
        }
    }
}

#[test]
fn names_that_no_file_can_have_are_only_an_error() {
    let digits = "0".repeat(70_000);
    let name = format!("x.part{digits}2.rar");
    assert!(try_open(name.as_ref(), &OpenOptions::default()).is_err());
}

#[test]
fn files_in_the_remaining_volumes_are_saved() {
    let [notes, sound, copy] = ["notes.txt", "sound.bin", "copy.txt"];
    /// The files that are lost without each of the six volumes.
    type Lost<'a> = [&'a [&'a str]; 6];
    // Where even the header of the sound is gone, nothing is known about it.
    let expected: [(&str, Lost<'_>, &[usize]); 2] = [
        (
            "rar4-volumes",
            [
                &[notes],
                &[notes],
                &[notes, copy],
                &[copy],
                &[copy],
                &[copy],
            ],
            &[2],
        ),
        (
            "rar5-volumes",
            [
                &[notes],
                &[notes],
                &[notes, sound],
                &[sound, copy],
                &[copy],
                &[copy],
            ],
            &[],
        ),
    ];
    for (set, expected, without_sound) in expected {
        let names = volumes(set);
        for (missing, bad) in expected.into_iter().enumerate() {
            let dir = without(&names, &names[missing]);
            let first = &names[usize::from(missing == 0)];
            let mut archive = try_open(&dir.path().join(first), &lenient()).unwrap();
            assert!(archive.info().damaged);
            let found = read_all(&mut archive);
            let is_known = |path: &&str| *path != sound || !without_sound.contains(&missing);
            let all: Vec<&str> = [notes, sound, copy].into_iter().filter(is_known).collect();
            assert!(found.iter().map(|(path, _)| path).eq(&all));
            let good: Vec<&str> = all.iter().filter(|p| !bad.contains(p)).copied().collect();
            assert_eq!(intact(&found), good, "{set} without volume {missing}");
            let mut failures = found.iter().filter_map(|(_, data)| data.as_ref().err());
            assert!(failures.all(|code| *code == MissingVolume));
        }
    }
}

/// Nothing in a solid archive is of use without the files before it.
#[test]
fn solid_archives_without_a_volume() {
    for set in ["rar2-volumes", "rar4-hidden", "rar5-hidden"] {
        let names = volumes(set);
        for missing in &names {
            let dir = without(&names, missing);
            let first = names.iter().find(|name| *name != missing).unwrap();
            let mut archive = try_open(&dir.path().join(first), &lenient()).unwrap();
            assert!(archive.info().damaged);
            let found = read_all(&mut archive);
            assert!(found.iter().any(|(_, data)| *data == Err(MissingVolume)));
            // Whatever can be read is right.
            intact(&found);
        }
    }
}

#[test]
fn volumes_in_the_wrong_order() {
    for set in ["rar4-volumes", "rar4-hidden", "rar5-volumes", "rar5-hidden"] {
        let names = volumes(set);
        let dir = without(&names, "");
        let second = dir.path().join(&names[1]);
        fs::copy(fixture(&names[2]), &second).unwrap();
        let first = dir.path().join(&names[0]);
        let error = try_open(&first, &with_password(PASSWORD)).unwrap_err();
        assert_eq!(error.code(), Corrupt, "{set}: {error}");
        assert_eq!(error.path(), Some(&*second));
        let mut archive = try_open(&first, &lenient()).unwrap();
        assert!(archive.info().damaged);
        intact(&read_all(&mut archive));
    }
}

/// The checksum of a file is in its last volume. Without it nothing tells that
/// the content is wrong, although there is as much of it as there should be.
#[test]
fn a_volume_that_is_there_twice() {
    let names = volumes("rar2-volumes");
    let dir = without(&names, "");
    fs::copy(fixture(&names[1]), dir.path().join(&names[2])).unwrap();
    let mut archive = try_open(&dir.path().join(&names[0]), &lenient()).unwrap();
    let found = read_all(&mut archive);
    assert_eq!(found, [("copy.txt".to_owned(), Err(MissingVolume))]);
}

#[test]
fn a_volume_of_another_archive() {
    let names = volumes("rar5-volumes");
    let dir = without(&names, "");
    let second = dir.path().join(&names[1]);
    fs::copy(fixture("rar4-volumes.part02.rar"), &second).unwrap();
    let first = dir.path().join(&names[0]);
    let error = try_open(&first, &OpenOptions::default()).unwrap_err();
    assert_eq!((error.code(), error.path()), (Corrupt, Some(&*second)));
    let mut archive = try_open(&first, &lenient()).unwrap();
    assert_eq!(intact(&read_all(&mut archive)), ["sound.bin", "copy.txt"]);
}

#[test]
fn a_volume_that_ends_too_early() {
    for set in ["rar4-volumes", "rar5-volumes"] {
        let names = volumes(set);
        let dir = without(&names, "");
        let second = dir.path().join(&names[1]);
        fs::write(&second, &load(&names[1])[..500]).unwrap();
        let first = dir.path().join(&names[0]);
        let error = try_open(&first, &OpenOptions::default()).unwrap_err();
        assert_eq!((error.code(), error.path()), (Truncated, Some(&*second)));
        let mut archive = try_open(&first, &lenient()).unwrap();
        let found = read_all(&mut archive);
        assert_eq!(intact(&found), ["sound.bin", "copy.txt"]);
        assert_eq!(failure(&found), ("notes.txt", Truncated));
    }
}

/// The checksum of the part tells which file to download again.
#[test]
fn a_damaged_volume_is_named() {
    for set in ["rar4-volumes", "rar5-volumes"] {
        let names = volumes(set);
        let dir = without(&names, "");
        let second = dir.path().join(&names[1]);
        let mut data = load(&names[1]);
        data[500] ^= 1;
        fs::write(&second, data).unwrap();
        let mut archive = open(&dir.path().join(&names[0]));
        let report = archive.test(&Selection::All, &Ctx::default()).unwrap();
        let failures: Vec<_> = report.failures.iter().map(|f| &*f.path).collect();
        assert_eq!(failures, ["notes.txt"]);
        let mut sink = |_: &Entry, data: &mut dyn Read| {
            let error = Error::from(data.read_to_end(&mut Vec::new()).unwrap_err());
            assert_eq!(error.path(), Some(&*second), "{set}: {error}");
            Ok(Flow::Stop)
        };
        archive
            .read_entries(&Selection::All, &Ctx::default(), &mut sink)
            .unwrap();
    }
}

#[test]
fn complete_archives_with_the_name_of_a_volume() {
    let dir = tempfile::tempdir().unwrap();
    for (name, from) in [("a.part2.rar", "rar5.rar"), ("b.r05", "rar2.rar")] {
        let path = dir.path().join(name);
        fs::copy(fixture(from), &path).unwrap();
        for first in ["a.part1.rar", "b.rar"] {
            let mut archive = open(&path);
            let all = archive.entries().len();
            assert_eq!(intact(&read_all(&mut archive)).len(), all);
            // The same again next to an archive that could be the first volume.
            fs::copy(fixture("rar4.rar"), dir.path().join(first)).unwrap();
        }
    }
}
