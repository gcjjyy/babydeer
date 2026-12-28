//! The commands with every format there is, as far as it can do what is asked for. New
//! formats are tested as soon as the engine knows them.

mod common;

use std::fs;

use babydeer_app::i18n::Texts;
use babydeer_core::{
    format::{FormatInfo, WriteCaps},
    testing::Rng,
};
use common::Place;
use serde_json::json;

type Format = (&'static FormatInfo, &'static WriteCaps);

/// Those that hold any number of files and can be written.
fn archives() -> Vec<Format> {
    let engine = babydeer_formats::engine();
    let all = engine
        .formats()
        .filter_map(|format| Some((format, format.write.as_ref()?)));
    let found: Vec<_> = all.filter(|(_, write)| write.multiple_entries).collect();
    assert!(found.len() >= 4, "where are ZIP and 7z?");
    found
}

fn name(format: Format, stem: &str) -> String {
    let extension = format.0.extensions[0].trim_start_matches('.');
    format!("{stem}.{extension}")
}

/// A folder with what is found on ordinary computers.
fn with_files() -> Place {
    let place = Place::new();
    place.write("files/읽어 보기.txt", "아기사슴\n".repeat(200));
    place.write("files/empty.txt", "");
    place.write("files/deeper/data.bin", Rng(7).bytes(70_000));
    place
}

const FILES: [&str; 3] = ["deeper/data.bin", "empty.txt", "읽어 보기.txt"];

/// Compare an extracted folder with the original.
#[track_caller]
fn is_same(place: &Place, folder: &str) {
    assert_eq!(place.files(folder), FILES, "{folder}");
    for file in FILES {
        let read = |folder: &str| fs::read(place.path(&format!("{folder}/{file}"))).unwrap();
        assert!(read(folder) == read("files"), "{folder}/{file}");
    }
}

/// Front ends do not show the English words of the engine to everybody.
#[test]
fn expert_options_are_explained() {
    let texts = Texts::english();
    let engine = babydeer_formats::engine();
    for format in engine.formats() {
        for option in format.write.iter().flat_map(|write| write.extra) {
            let name = format!("formats.{}", option.key);
            let has_both = texts.has(&name) && texts.has(&format!("{name}Hint"));
            assert!(has_both, "{}: {name}", format.id);
            assert!(!option.values.is_empty(), "{}: {}", format.id, option.key);
        }
    }
    let shown = Place::new().run(&["formats", "7z", "--lang", "ko"]).ok();
    assert!(shown.contains("--set dictionary=64k-1g"), "{shown}");
    assert!(shown.contains("사전 크기: "), "{shown}");
}

/// Warnings are allowed: some formats cannot hold everything.
#[track_caller]
fn works(place: &Place, args: &[&str]) {
    let run = place.run(args);
    assert_eq!(run.code, 0, "{args:?}: {}{}", run.out, run.err);
}

#[test]
fn files_survive_every_format() {
    let place = with_files();
    for format in archives() {
        let archive = name(format, "a");
        let created = place.data(&["create", &archive, "files"]);
        assert_eq!(created["files"], FILES.len(), "{archive}");
        assert_eq!(place.data(&["info", &archive])["format"], format.0.id);
        works(&place, &["test", &archive]);
        let out = format!("out-{}", format.0.id);
        works(&place, &["extract", &archive, "-o", &out]);
        is_same(&place, &format!("{out}/files"));
        let text = place.run(&["cat", &archive, "files/읽어 보기.txt"]).ok();
        assert_eq!(text, "아기사슴\n".repeat(200), "{archive}");
        fs::remove_file(place.path(&archive)).unwrap();
    }
}

#[test]
fn passwords_in_every_format() {
    let place = with_files();
    for format in archives() {
        for cipher in format.1.encryption {
            let archive = name(format, "a");
            let create = [
                "create",
                &archive,
                "files",
                "-p",
                "secret",
                "--encryption",
                cipher.id,
            ];
            works(&place, &create);
            assert_eq!(
                place.error(&["test", &archive])["code"],
                "password_required",
                "{archive}"
            );
            let wrong = place.error(&["test", &archive, "-p", "wrong"]);
            assert_eq!(
                wrong["code"], "wrong_password",
                "{archive}, {}",
                cipher.name
            );
            let out = format!("out-{}-{}", format.0.id, cipher.id);
            works(&place, &["extract", &archive, "-p", "secret", "-o", &out]);
            is_same(&place, &format!("{out}/files"));
            fs::remove_file(place.path(&archive)).unwrap();
        }
        let hide = |archive: &str| {
            place.run(&[
                "create",
                archive,
                "files",
                "-p",
                "secret",
                "--encrypt-names",
            ])
        };
        let archive = name(format, "hidden");
        if format.1.encrypt_names {
            assert_eq!(hide(&archive).code, 0, "{archive}");
            assert_eq!(
                place.error(&["list", &archive])["code"],
                "password_required"
            );
            works(&place, &["list", &archive, "-p", "secret"]);
        } else {
            hide(&archive).fails(4);
        }
    }
}

#[test]
fn parts_in_every_format() {
    let place = with_files();
    for format in archives().into_iter().filter(|format| format.1.volumes) {
        // The last one of a set is the smallest, and none is without files.
        let archive = name(format, "a");
        let folder = format!("set-{}", format.0.id);
        let output = format!("{folder}/{archive}");
        let create = place.data(&["create", &output, "files", "-l", "0", "-v", "64K"]);
        let parts = create["archives"][0]["outputs"].as_array().unwrap();
        // Two, except for images of discs, which are larger than what is in them.
        assert!(parts.len() >= 2, "{parts:?}");
        let [first, last] = [parts.first(), parts.last()].map(|p| p.unwrap().as_str().unwrap());
        let out = format!("out-{}", format.0.id);
        works(&place, &["extract", first, "-o", &out]);
        is_same(&place, &format!("{out}/files"));
        fs::remove_file(last).unwrap();
        assert_eq!(
            place.error(&["test", first])["code"],
            "missing_volume",
            "{archive}"
        );
    }
}

/// Not every format can also split or encrypt files that are packed together. Then they
/// have to be packed one by one.
#[test]
fn solid_archives_in_every_format() {
    let place = with_files();
    for format in archives().into_iter().filter(|format| format.1.solid) {
        let archive = name(format, "a");
        works(&place, &["create", &archive, "files", "--solid", "yes"]);
        let mut changes = Vec::new();
        if !format.1.encryption.is_empty() {
            changes.push(["--new-password", "secret"]);
        }
        if format.1.volumes {
            changes.push(["-v", "64K"]);
        }
        for (i, [option, value]) in changes.into_iter().enumerate() {
            let folder = format!("{}-{i}", format.0.id);
            let output = format!("{folder}/{archive}");
            let data = place.data(&["convert", &archive, "-o", &output, option, value]);
            let first = data["archives"][0]["outputs"][0].as_str().unwrap();
            let out = format!("{folder}/out");
            works(&place, &["extract", first, "-p", "secret", "-o", &out]);
            is_same(&place, &format!("{out}/files"));
        }
    }
}

#[test]
fn changes_in_every_format() {
    let place = with_files();
    place.write("new.txt", "new");
    for format in archives().into_iter().filter(|format| format.1.edit) {
        let archive = name(format, "a");
        works(&place, &["create", &archive, "files"]);
        works(
            &place,
            &["add", &archive, "new.txt", "--to", "files/새 폴더"],
        );
        works(
            &place,
            &["rename", &archive, "files/empty.txt", "files/nothing.txt"],
        );
        works(&place, &["delete", &archive, "files/deeper"]);
        works(&place, &["mkdir", &archive, "files/a"]);
        let names = place
            .run(&["list", &archive, "--names", "--sort", "name"])
            .ok();
        // Whether folders have entries of their own depends on the format.
        let files: Vec<_> = names.lines().filter(|name| !name.ends_with('/')).collect();
        let expected = [
            "files/nothing.txt",
            "files/새 폴더/new.txt",
            "files/읽어 보기.txt",
        ];
        let mut sorted = files.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, expected, "{archive}");
        assert!(names.contains("files/a/\n"), "{names}");
        assert_eq!(
            place.run(&["cat", &archive, "files/새 폴더/new.txt"]).ok(),
            "new"
        );
        works(&place, &["test", &archive]);
        let comment = place.run(&["comment", &archive, "for you"]);
        if format.1.comment {
            assert_eq!(comment.code, 0, "{comment:?}");
            assert_eq!(place.data(&["comment", &archive])["comment"], "for you");
        } else {
            comment.fails(4);
        }
        fs::remove_file(place.path(&archive)).unwrap();
    }
}

/// It may be a signature, or a second archive that somebody has appended.
#[test]
fn what_follows_behind_an_archive_is_not_lost() {
    let place = with_files();
    for format in archives().into_iter().filter(|format| format.1.edit) {
        let archive = name(format, "a");
        works(&place, &["create", &archive, "files"]);
        let whole = fs::read(place.path(&archive)).unwrap();
        let more = [&whole[..], &[0; 300], b"something else"].concat();
        place.write(&archive, &more);
        let run = place.run(&["delete", &archive, "files/empty.txt"]);
        assert_ne!(run.code, 0, "{archive}: {run:?}");
        // Some formats do not permit it at all, and then nothing can be opened.
        if place.run(&["info", &archive]).code == 0 {
            let info = place.data(&["info", &archive]);
            assert_eq!(info["can_edit"], false, "{archive}");
        }
        assert!(fs::read(place.path(&archive)).unwrap() == more, "{archive}");

        // Tapes and transfer protocols fill up files with zeros.
        place.write(&archive, [&whole[..], &[0; 300]].concat());
        if place.run(&["test", &archive]).code == 0 {
            works(&place, &["delete", &archive, "files/empty.txt"]);
            works(&place, &["test", &archive]);
        }
        fs::remove_file(place.path(&archive)).unwrap();
    }
}

#[test]
fn from_every_format_to_the_next() {
    let place = with_files();
    let all = archives();
    let mut archive = name(all[0], "a0");
    works(&place, &["create", &archive, "files"]);
    for (i, format) in all.iter().enumerate().skip(1) {
        let next = name(*format, &format!("a{i}"));
        works(&place, &["convert", &archive, "-o", &next]);
        archive = next;
    }
    works(&place, &["extract", &archive, "-o", "out"]);
    is_same(&place, "out/files");
}

#[test]
fn an_archive_inside_another_one() {
    let place = with_files();
    works(&place, &["create", "inner.7z", "files"]);
    fs::create_dir(place.path("box")).unwrap();
    fs::rename(place.path("inner.7z"), place.path("box/inner.7z")).unwrap();
    works(&place, &["create", "outer.zip", "box"]);
    let nested = "outer.zip/box/inner.7z";
    let names = place.run(&["list", nested, "--names", "files/*.txt"]).ok();
    assert_eq!(names, "files/empty.txt\nfiles/읽어 보기.txt\n");
    let info = place.data(&["info", nested]);
    assert_eq!(
        (&info["format"], &info["can_edit"]),
        (&json!("7z"), &json!(false))
    );
    works(&place, &["test", nested]);
    assert_eq!(place.run(&["cat", nested, "files/empty.txt"]).ok(), "");
    works(&place, &["extract", nested, "-o", "out"]);
    is_same(&place, "out/files");
    works(&place, &["convert", nested, "-o", "taken.zip"]);
    works(&place, &["test", "taken.zip"]);
    let e = place.error(&["delete", nested, "files/empty.txt"]);
    assert_eq!(e["code"], "unsupported_operation");
    let e = place.error(&["list", "outer.zip/box/other.7z"]);
    assert_eq!(
        (&e["code"], &e["path"]),
        (&json!("not_found"), &json!("outer.zip/box/other.7z"))
    );
}
