//! Every command as a script would use it.

mod common;

use std::{fs, path::Path};

use babydeer_core::{EntryKind, testing::TestBox};
use common::{FILE, Place, check_document, finish};
use serde_json::{Value, json};

/// `path` of each object in a list.
fn paths(list: &Value) -> Vec<&str> {
    let list = list.as_array().unwrap_or_else(|| panic!("no list: {list}"));
    list.iter().map(|e| e["path"].as_str().unwrap()).collect()
}

#[test]
fn extract() {
    let place = Place::with_archive();
    let out = place.run(&["extract", "a.tbox"]).ok();
    assert_eq!(out, "2 files (18 B) extracted to a\n");
    assert_eq!(place.files("a"), ["docs/two.txt", "one.txt"]);

    let data = place.data(&["x", "a.tbox", "-o", "out", "docs"]);
    let archive = &data["archives"][0];
    assert_eq!((&data["files"], &data["bytes"]), (&json!(1), &json!(12)));
    assert_eq!(archive["archive"], "a.tbox");
    assert_eq!(archive["extracted"], true);
    assert_eq!(
        archive["outputs"][0],
        place.path("out/docs").to_str().unwrap()
    );
    assert_eq!(place.files("out"), ["docs/two.txt"]);

    let again = place.data(&[
        "extract",
        "a.tbox",
        "docs/",
        "-o",
        "out",
        "--on-conflict",
        "skip",
    ]);
    assert_eq!(again["files"], 0);
    assert_eq!(again["archives"][0]["skipped"], 1);

    // Nothing is printed twice or in between with --quiet.
    assert_eq!(place.run(&["-q", "x", "a.tbox", "-o", "quiet"]).ok(), "");
}

#[test]
fn options_may_be_written_in_many_ways() {
    let place = Place::with_archive();
    let calls: [&[&str]; 7] = [
        &["extract", "a.tbox", "one.txt", "-o", "out"],
        &["extract", "-oout", "a.tbox", "one.txt"],
        &["-q", "extract", "a.tbox", "-o=out", "one.txt"],
        &["x", "-o:out", "a.tbox", "one.txt"],
        &["x", "--output=out", "a.tbox", "one.txt"],
        &["x", "--output", "out", "--", "a.tbox", "one.txt"],
        &["unzip", "a.tbox", "-o", "out", "one.txt"],
    ];
    for call in calls {
        let run = place.run(call);
        assert_eq!(run.code, 0, "{call:?}: {}", run.err);
        assert_eq!(place.files("out"), ["one.txt"], "{call:?}");
        fs::remove_dir_all(place.path("out")).unwrap();
    }
    place.run(&["e", "a.tbox", "-o", "flat"]).ok();
    assert_eq!(place.files("flat"), ["one.txt", "two.txt"]);
    let e = place.run(&["x", "a.tbox", "-p:secret"]).fails(2);
    assert!(e.contains("-p TEXT"), "{e}");
}

#[test]
fn existing_files_stop_everything_unless_told_otherwise() {
    let place = Place::with_archive();
    place.write("out/one.txt", "mine");
    let extract = |more: &[&str]| {
        let base = ["x", "a.tbox", "-o", "out", "--folder", "never"];
        place.run(&[&base[..], more].concat())
    };
    let e = extract(&[]).fails(7);
    assert!(e.contains("one.txt") && e.contains("--on-conflict"), "{e}");
    assert_eq!(place.files("out"), ["one.txt"]);
    assert_eq!(place.read("out/one.txt"), "mine");
    let error = place.error(&["x", "a.tbox", "-o", "out", "--folder", "never"]);
    assert_eq!(error["code"], "already_exists");
    let existing = Path::new("out").join("one.txt");
    assert_eq!(error["path"], existing.to_str().unwrap());
    assert!(error["hint"].as_str().unwrap().contains("--on-conflict"));

    let out = extract(&["--on-conflict", "skip"]).ok();
    assert!(out.contains("1 was left out."), "{out}");
    assert_eq!(place.read("out/one.txt"), "mine");
    assert_eq!(place.files("out"), ["docs/two.txt", "one.txt"]);
    extract(&["--on-conflict", "rename", "one.txt"]).ok();
    assert_eq!(
        place.files("out"),
        ["docs/two.txt", "one (2).txt", "one.txt"]
    );
    // Entries of the test format are from 2020.
    extract(&["--on-conflict", "newer"]).ok();
    assert_eq!(place.read("out/one.txt"), "mine");
    extract(&["--on-conflict", "older"]).ok();
    assert_eq!(place.read("out/one.txt"), "first\n");
    place.write("out/one.txt", "mine");
    extract(&["--on-conflict", "overwrite"]).ok();
    assert_eq!(place.read("out/one.txt"), "first\n");
}

#[test]
fn choosing_what_to_extract_and_where() {
    let place = Place::new();
    let files = [
        ("p/a.txt", "a"),
        ("p/b.log", "b"),
        ("p/q/c.txt", "c"),
        ("p/.DS_Store", "junk"),
    ];
    place.archive("a.tbox", &files);
    let get = |more: &[&str]| {
        let _ = fs::remove_dir_all(place.path("out"));
        let run = place.run(&[&["x", "a.tbox", "-o", "out"], more].concat());
        assert_eq!((run.code, run.err.as_str()), (0, ""), "{more:?}");
        place.files("out")
    };
    assert_eq!(get(&[]), ["p/a.txt", "p/b.log", "p/q/c.txt"]);
    assert_eq!(get(&["--junk", "p/.*"]), ["p/.DS_Store"]);
    assert_eq!(get(&["*.txt"]), ["p/a.txt", "p/q/c.txt"]);
    assert_eq!(get(&["p/*.txt"]), ["p/a.txt"]);
    assert_eq!(get(&["-x", "*.txt"]), ["p/b.log"]);
    assert_eq!(get(&["--include", "*.txt", "--exclude", "q"]), ["p/a.txt"]);
    assert_eq!(
        get(&["--strip-components", "1"]),
        ["a/a.txt", "a/b.log", "a/q/c.txt"]
    );
    assert_eq!(get(&["--folder", "always", "p/q"]), ["a/p/q/c.txt"]);
    assert_eq!(
        get(&["--flat", "--folder", "never"]),
        ["a.txt", "b.log", "c.txt"]
    );
    place.write("patterns", "# comment\n*.log\n\nq/\n");
    assert_eq!(get(&["--exclude-from", "patterns"]), ["p/a.txt"]);

    let e = place.run(&["x", "a.tbox", "nothing*"]).fails(3);
    assert!(e.contains("nothing*"), "{e}");
    let e = place.error(&["x", "a.tbox", "--max-size", "2"]);
    assert_eq!(e["code"], "limit_exceeded");
    let e = place.error(&["x", "a.tbox", "--max-files", "1"]);
    assert_eq!(e["code"], "limit_exceeded");
    assert_eq!(place.files(""), ["a.tbox", "out/p/a.txt", "patterns"]);
}

/// The rest of it could not be extracted any more, and nobody could try again.
#[test]
fn an_archive_is_not_replaced_by_a_file_in_it() {
    let place = Place::new();
    let files = [("a.tbox", "inner"), ("b.txt", "b")];
    for policy in ["overwrite", "newer", "older"] {
        let archive = place.archive("a.tbox", &files);
        let before = fs::read(&archive).unwrap();
        let run = place.run(&["x", "a.tbox", "--folder", "never", "--on-conflict", policy]);
        assert_eq!(run.code, 0, "{run:?}");
        assert!(fs::read(&archive).unwrap() == before, "{policy}");
        assert_eq!(place.read("b.txt"), "b");
    }
    assert_eq!(place.read("a (2).tbox"), "inner");
}

#[test]
fn a_dry_run_changes_nothing() {
    let place = Place::with_archive();
    place.write("out/one.txt", "mine");
    let args = ["x", "a.tbox", "-o", "out", "--folder", "never", "--dry-run"];
    let out = place.run(&args).ok();
    assert!(out.contains("one.txt  (exists already)\n"), "{out}");
    assert!(out.contains("2 files (18 B) would be extracted"), "{out}");
    let data = place.data(&args);
    let archive = &data["archives"][0];
    assert_eq!(archive["extracted"], false);
    assert_eq!(archive["plan"][0]["entry"], "one.txt");
    assert_eq!(archive["plan"][0]["exists"], true);
    assert_eq!(place.files("out"), ["one.txt"]);

    let args = ["create", "new.tbox", "out", "--dry-run"];
    let out = place.run(&args).ok();
    assert_eq!(
        out,
        "out/\nout/one.txt\nnew.tbox would contain 1 file, 4 B\n"
    );
    assert_eq!(place.data(&args)["archives"][0]["plan"][1]["size"], 4);
    assert!(!place.path("new.tbox").exists());

    let before = fs::read(place.path("a.tbox")).unwrap();
    let out = place.run(&["delete", "a.tbox", "docs", "--dry-run"]).ok();
    assert_eq!(out, "- docs/two.txt\na.tbox: would be changed: 1 deleted\n");
    let out = place
        .run(&["rename", "a.tbox", "one.txt", "1.txt", "--dry-run"])
        .ok();
    assert!(out.starts_with("  one.txt -> 1.txt\n"), "{out}");
    assert_eq!(fs::read(place.path("a.tbox")).unwrap(), before);
}

#[test]
fn many_archives_at_once() {
    let place = Place::with_archive();
    place.archive("b.tbox", &[("only.txt", "x")]);
    place.write("bad.tbox", "nonsense");
    let args = [
        "x",
        "--each",
        "a.tbox",
        "bad.tbox",
        "b.tbox",
        "missing.tbox",
        "-o",
        "out",
    ];
    let run = place.run(&args);
    let e = run.err.clone();
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.out.contains("a.tbox: 2 files"), "{run:?}");
    assert!(
        e.contains("  bad.tbox: ") && e.contains("  missing.tbox: "),
        "{e}"
    );
    assert_eq!(
        place.files("out"),
        ["a/docs/two.txt", "a/one.txt", "only.txt"]
    );

    let document = place.json(&["test", "a.tbox", "bad.tbox", "b.tbox"]);
    assert_eq!(document["error"]["code"], "partial_failure");
    let archives = document["data"]["archives"].as_array().unwrap();
    let intact: Vec<_> = archives
        .iter()
        .map(|a| a["intact"].as_bool().unwrap())
        .collect();
    assert_eq!(intact, [true, false, true]);
    assert_eq!(archives[1]["error"]["code"], "unknown_format");
    assert_eq!(archives[1]["error"]["path"], "bad.tbox");
}

#[test]
fn archives_go_to_the_trash_after_complete_success() {
    let place = Place::with_archive();
    let e = place
        .run(&["x", "a.tbox", "one.txt", "--delete-archive"])
        .fails(2);
    assert!(e.contains("--delete-archive"), "{e}");
    let data = place.data(&["x", "a.tbox", "--delete-archive"]);
    assert_eq!(data["archives"][0]["trashed"], true);
    assert_eq!(place.files(""), ["a/docs/two.txt", "a/one.txt"]);
    assert!(place.state("trash/a.tbox").exists());
}

#[test]
fn list() {
    let place = Place::with_archive();
    let out = place.run(&["list", "a.tbox"]).ok();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    assert!(lines[0].trim_start().starts_with("Size"), "{out}");
    assert!(
        lines[1].starts_with(" 6 B") && lines[1].ends_with("  one.txt"),
        "{out}"
    );
    assert!(
        lines[2].starts_with("12 B") && lines[2].ends_with("  docs/two.txt"),
        "{out}"
    );
    assert!(lines[3].starts_with("2 files, 18 B"), "{out}");

    let data = place.data(&["ls", "a.tbox"]);
    assert_eq!(paths(&data["entries"]), ["one.txt", "docs/two.txt"]);
    assert_eq!(data["format"], "testbox");
    assert_eq!(
        (&data["total"], &data["files"], &data["size"]),
        (&json!(2), &json!(2), &json!(18))
    );
    let entry = &data["entries"][0];
    assert_eq!(
        (&entry["type"], &entry["size"]),
        (&json!("file"), &json!(6))
    );
    assert!(
        entry["modified"].as_str().unwrap().ends_with('Z'),
        "{entry}"
    );
    assert_eq!(entry["crc32"].as_str().unwrap().len(), 8);

    let out = place.run(&["list", "a.tbox", "--names"]).ok();
    assert_eq!(out, "one.txt\ndocs/two.txt\n");
    let out = place.run(&["list", "a.tbox", "--names", "-0", "docs"]).ok();
    assert_eq!(out, "docs/two.txt\0");
}

#[test]
fn list_sorted_shortened_and_folded() {
    let place = Place::new();
    let files = [("b/2", "22"), ("b/sub/3", "333"), ("a", "4444"), ("c", "")];
    place.archive("a.tbox", &files);
    let entries = |more: &[&str]| {
        let data = place.data(&[&["list", "a.tbox"], more].concat());
        let entries = data["entries"].as_array().unwrap().iter();
        let names: Vec<_> = entries
            .map(|e| e["path"].as_str().unwrap().to_owned())
            .collect();
        (names.join(" "), data)
    };
    assert_eq!(entries(&["--sort", "name"]).0, "a b/2 b/sub/3 c");
    assert_eq!(entries(&["--sort", "size"]).0, "a b/sub/3 b/2 c");
    assert_eq!(
        entries(&["--sort", "size", "--reverse"]).0,
        "c b/2 b/sub/3 a"
    );
    let (part, data) = entries(&["--offset", "1", "--limit", "2"]);
    assert_eq!((part.as_str(), &data["total"]), ("b/sub/3 a", &json!(4)));
    let (folded, data) = entries(&["--depth", "1"]);
    assert_eq!(folded, "b a c");
    let folder = &data["entries"][0];
    let facts = (&folder["type"], &folder["files"], &folder["size"]);
    assert_eq!(facts, (&json!("folder"), &json!(2), &json!(5)));
    assert_eq!(data["files"], 4);

    let run = place.run(&["list", "a.tbox", "--limit", "1"]);
    assert!(run.err.contains("1 of 4 entries"), "{run:?}");
    let out = place.run(&["list", "a.tbox", "--tree"]).ok();
    let tree = "|-- b/\n|   |-- 2  2 B\n|   `-- sub/\n|       `-- 3  3 B\n|-- a  4 B\n`-- c  0 B\n";
    assert!(out.starts_with(tree), "{out}");
}

#[test]
fn names_cannot_do_harm() {
    let place = Place::new();
    let name = "evil\x1b[2J\u{202e}gpj.txt";
    let entries: [(&str, EntryKind, &[u8]); 2] = [
        (name, FILE, b"x\x1b[31mred"),
        ("한글 폴더/日本語.txt", FILE, "내용\n".as_bytes()),
    ];
    place.write("a.tbox", TestBox::build(&entries));
    let out = place.run(&["list", "a.tbox"]).ok();
    assert!(
        !out.contains('\x1b') && !out.contains('\u{202e}'),
        "{out:?}"
    );
    assert!(out.contains(r"evil\u{1b}[2J\u{202e}gpj.txt"), "{out}");
    assert!(out.contains("한글 폴더/日本語.txt"), "{out}");
    // Programs get the real name.
    assert_eq!(paths(&place.data(&["list", "a.tbox"])["entries"])[0], name);
    assert_eq!(
        place.run(&["cat", "a.tbox", "한글 폴더/日本語.txt"]).ok(),
        "내용\n"
    );
}

#[test]
fn info() {
    let place = Place::with_archive();
    let out = place.run(&["info", "a.tbox"]).ok();
    assert!(out.contains("Test Box") && out.contains("2 files"), "{out}");
    let data = place.data(&["info", "a.tbox"]);
    assert_eq!(
        (&data["format"], &data["files"]),
        (&json!("testbox"), &json!(2))
    );
    assert_eq!(
        (&data["encrypted"], &data["can_edit"]),
        (&json!(false), &json!(true))
    );
}

#[test]
fn test_limits_the_selected_files_of_each_archive() {
    let place = Place::with_archive();
    let error = place.error(&["test", "a.tbox", "--max-size", "17"]);
    assert_eq!(error["code"], "limit_exceeded");
    let error = place.error(&["test", "a.tbox", "--include", "one.txt", "--max-files", "1"]);
    assert_eq!(error["code"], "limit_exceeded");
    let selected = place.data(&["t", "a.tbox", "--include", "one.txt", "--max-size", "6"]);
    assert_eq!(selected["bytes"], 6);
    let both = place.data(&["test", "a.tbox", "a.tbox", "--max-size", "18"]);
    assert_eq!(both["bytes"], 36);
}

#[test]
fn damaged_archives() {
    let place = Place::with_archive();
    let mut bytes = fs::read(place.path("a.tbox")).unwrap();
    let at = bytes.windows(6).position(|w| w == b"second").unwrap();
    bytes[at] ^= 1;
    place.write("bad.tbox", &bytes);
    let run = place.run(&["test", "bad.tbox"]);
    assert_eq!(run.code, 1);
    assert!(
        run.err
            .contains("  docs/two.txt: The content of the file is damaged."),
        "{run:?}"
    );
    assert!(run.out.contains("bad.tbox: 1 file is damaged"), "{run:?}");
    let document = place.json(&["test", "bad.tbox"]);
    let failure = &document["data"]["archives"][0]["failures"][0];
    assert_eq!(failure["code"], "checksum_mismatch");
    assert_eq!(failure["entry"], "docs/two.txt");

    // Damaged files are not left behind, unless they are wanted.
    assert_eq!(place.run(&["x", "bad.tbox", "-o", "out"]).code, 1);
    assert_eq!(place.files("out"), ["bad/one.txt"]);
    assert_eq!(
        place
            .run(&["x", "bad.tbox", "-o", "all", "--keep-broken"])
            .code,
        1
    );
    assert_eq!(place.files("all/bad"), ["docs/two.txt", "one.txt"]);

    let run = place.run(&["repair", "bad.tbox"]);
    assert_eq!(run.code, 1);
    assert_eq!(run.out, "1 file (6 B) rescued to bad.repair.tbox\n");
    assert_eq!(place.run(&["test", "bad.repair.tbox"]).code, 0);
    let out = place.run(&["repair", "a.tbox"]).ok();
    assert!(out.contains("nothing is damaged"), "{out}");
    assert_eq!(place.data(&["repair", "a.tbox"])["intact"], true);

    place.write("cut.tbox", &bytes[..bytes.len() - 5]);
    place.run(&["test", "cut.tbox"]).fails(5);
    let cut = &place.json(&["test", "cut.tbox"])["data"]["archives"][0];
    assert_eq!((&cut["intact"], &cut["files"]), (&json!(false), &json!(1)));
    assert_eq!(cut["error"]["code"], "truncated_archive");
    place.write("other", "no archive");
    place.run(&["list", "other"]).fails(4);
    place.run(&["list", "missing.tbox"]).fails(3);
}

#[test]
fn rar_repair_uses_the_recovery_record_and_keeps_the_original() {
    let place = Place::new();
    let mut bytes = include_bytes!("../../babydeer-rar/tests/fixtures/rar5-stored.rar").to_vec();
    let text = "안녕하세요".as_bytes();
    let first = bytes.windows(text.len()).position(|w| w == text).unwrap();
    bytes[first] ^= 1;
    let archive = place.write("bad.rar", &bytes);
    assert_eq!(
        place.error(&["test", "bad.rar"])["code"],
        "checksum_mismatch"
    );
    let report = place.data(&["repair", "bad.rar"]);
    assert_eq!(report["intact"], false);
    assert_eq!(report["files"], 1);
    assert_eq!(report["format"], "zip");
    assert_eq!(fs::read(archive).unwrap(), bytes);
    let recovered = place.run(&["cat", "bad.repair.zip", "folder/한글.txt"]);
    assert_eq!(recovered.ok(), "안녕하세요\n");
}

#[test]
fn cat() {
    let place = Place::new();
    let entries: [(&str, EntryKind, &[u8]); 3] = [
        ("a.txt", FILE, b"1\n2\n3\n4\n"),
        ("b.bin", FILE, b"\0\xff\x01\0"),
        ("c.txt", FILE, b"\xc7\xd1\xb1\xdb"),
    ];
    place.write("a.tbox", TestBox::build(&entries));
    assert_eq!(place.run(&["cat", "a.tbox", "a.txt"]).ok(), "1\n2\n3\n4\n");
    assert_eq!(
        place
            .run(&["cat", "a.tbox", "a.txt", "--lines", "2:3"])
            .ok(),
        "2\n3\n"
    );
    assert_eq!(
        place
            .run(&["cat", "a.tbox", "a.txt", "--max-bytes", "3"])
            .ok(),
        "1\n2"
    );
    // Not in the middle of a character, which would make it something else.
    let korean = b"\xbe\xc8\xb3\xe7\xc7\xcf\xbc\xbc\xbf\xe4 \xc7\xd1\xb1\xdb \xb9\xae\xbc\xad";
    place.write("old.tbox", TestBox::build(&[("a.txt", FILE, &korean[..])]));
    let data = place.data(&["cat", "old.tbox", "a.txt", "--max-bytes", "14"]);
    assert_eq!(data["files"][0]["text"], "안녕하세요 한", "{data:#}");
    assert_eq!(place.run(&["cat", "a.tbox", "b.bin"]).raw, b"\0\xff\x01\0");
    // In the order they are asked for.
    let run = place.run(&["cat", "a.tbox", "b.bin", "a.txt"]);
    assert_eq!(run.raw, b"\0\xff\x01\x001\n2\n3\n4\n");

    let data = place.data(&["cat", "a.tbox", "*.txt", "b.bin"]);
    let files = data["files"].as_array().unwrap();
    assert_eq!(files[0]["text"], "1\n2\n3\n4\n");
    assert_eq!(
        (&files[1]["text"], &files[1]["encoding"]),
        (&json!("한글"), &json!("cp949"))
    );
    assert_eq!(
        (&files[2]["base64"], files[2].get("text")),
        (&json!("AP8BAA=="), None)
    );
    let data = place.data(&["cat", "a.tbox", "a.txt", "--lines", "1:2"]);
    let file = &data["files"][0];
    assert_eq!(
        (&file["text"], &file["truncated"]),
        (&json!("1\n2\n"), &json!(true))
    );
    place.run(&["cat", "a.tbox", "none"]).fails(3);
    place
        .run(&["cat", "a.tbox", "a.txt", "--lines", "x"])
        .fails(2);
}

#[test]
fn search() {
    let place = Place::with_archive();
    let out = place.run(&["search", "a.tbox", "LINE", "-i"]).ok();
    assert_eq!(out, "docs/two.txt:2: line\n");
    let out = place
        .run(&["search", "a.tbox", "-e", "^l.ne$", "--context", "1"])
        .ok();
    assert_eq!(out, "docs/two.txt-1- second\ndocs/two.txt:2: line\n");
    let out = place.run(&["search", "a.tbox", "two", "--names"]).ok();
    assert_eq!(out, "docs/two.txt\n");
    let data = place.data(&["search", "a.tbox", "s", "--only", "one.txt"]);
    let hits = data["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (&hits[0]["line"], &hits[0]["start"], &hits[0]["end"]),
        (&json!(1), &json!(3), &json!(4))
    );
    let run = place.run(&["search", "a.tbox", "absent"]);
    assert_eq!((run.code, run.out.as_str()), (0, ""));
    assert!(run.err.contains("Nothing found in 2 files"), "{run:?}");

    place.archive(
        "pictures.tbox",
        &[("a.png", "\u{89}PNG\0\0\0\r"), ("a", "PNG")],
    );
    let data = place.data(&["search", "pictures.tbox", "PNG"]);
    assert_eq!((&data["files"], &data["skipped"]), (&json!(1), &json!(1)));
    assert_eq!(
        data["skipped_entries"],
        json!([{"entry": "a.png", "reason": "not_text"}])
    );
}

#[test]
fn create() {
    let place = Place::new();
    place.write("사진/여름.txt", "summer");
    place.write("사진/.DS_Store", "junk");
    place.write("b.log", "log");
    let out = place.run(&["create", "new.tbox", "사진", "b.log"]).ok();
    assert!(out.starts_with("new.tbox created: 2 files, 9 B"), "{out}");
    let names = |archive: &str| {
        let mut names: Vec<_> = place
            .run(&["list", archive, "--names"])
            .ok()
            .lines()
            .map(str::to_owned)
            .collect();
        names.sort();
        names
    };
    assert_eq!(names("new.tbox"), ["b.log", "사진/", "사진/여름.txt"]);

    let e = place.run(&["create", "new.tbox", "b.log"]).fails(7);
    assert!(e.contains("new.tbox"), "{e}");
    let data = place.data(&["create", "new.tbox", "b.log", "--on-conflict", "rename"]);
    let archive = &data["archives"][0];
    assert_eq!(
        archive["archive"],
        place.path("new (2).tbox").to_str().unwrap()
    );
    assert_eq!(
        (&archive["files"], &archive["created"]),
        (&json!(1), &json!(true))
    );
    place
        .run(&["create", "new.tbox", "b.log", "--on-conflict", "overwrite"])
        .ok();
    assert_eq!(names("new.tbox"), ["b.log"]);

    let make = |more: &[&str]| {
        let args = [&["create", "x.tbox", "--on-conflict", "overwrite"], more].concat();
        assert_eq!(place.run(&args).code, 0, "{more:?}");
        names("x.tbox")
    };
    assert_eq!(
        make(&["사진", "--junk", "-x", "여름*"]),
        ["사진/", "사진/.DS_Store"]
    );
    assert_eq!(make(&["사진", "--contents"]), ["여름.txt"]);
    assert_eq!(
        make(&["b.log", "--prefix", "logs/2024"]),
        ["logs/2024/b.log"]
    );
    assert_eq!(make(&["사진", "b.log", "--include", "*.log"]), ["b.log"]);

    // The other way to name the archive.
    place.run(&["create", "-o", "y.tbox", "b.log"]).ok();
    assert_eq!(names("y.tbox"), ["b.log"]);
}

#[test]
fn creating_in_wrong_ways() {
    let place = Place::new();
    place.write("photos/a.jpg", "a");
    let hint = |args: &[&str], code: i32, text: &str| {
        let e = place.run(args).fails(code);
        assert!(e.contains(text), "{args:?}: {e}");
    };
    hint(
        &["create", "photos"],
        2,
        "babydeer create photos.zip photos",
    );
    hint(&["create", "x.tbox"], 2, "no files");
    hint(&["create", "x.unknown", "photos"], 2, "x.unknown");
    hint(&["create", "x.tbox", "missing"], 3, "missing");
    hint(&["create", "x.tbox", "photos", "-m", "magic"], 2, "magic");
    hint(
        &["create", "x.tbox", "photos", "--set", "x"],
        2,
        "KEY=VALUE",
    );
    hint(&["create", "--each", "photos"], 2, "-f zip");
    hint(
        &["create", "x.tbox", "photos", "--on-conflict", "skip"],
        2,
        "--on-conflict",
    );
    hint(&["create", "x.tbox", "photos", "-v", "10"], 2, "65536");
    assert_eq!(place.files(""), ["photos/a.jpg"]);
}

#[test]
fn one_archive_for_each() {
    let place = Place::new();
    place.write("in/a.psd", "a");
    place.write("in/a.tif", "b");
    place.write("in/folder/c", "c");
    let args = [
        "create",
        "--each",
        "-f",
        "testbox",
        "in/a.psd",
        "in/a.tif",
        "in/folder",
        "-o",
        "out",
    ];
    let out = place.run(&args).ok();
    assert_eq!(out.lines().count(), 3, "{out}");
    assert_eq!(
        place.files("out"),
        ["a.psd.tbox", "a.tif.tbox", "folder.tbox"]
    );
}

#[test]
fn originals_go_to_the_trash_after_the_test() {
    let place = Place::new();
    place.write("d/a", "a");
    let data = place.data(&["create", "d.tbox", "d", "--delete-source"]);
    let archive = &data["archives"][0];
    assert_eq!(
        (&archive["tested"], &archive["trashed"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(place.files(""), ["d.tbox"]);
    assert!(place.state("trash/d/a").exists());
    let run = place.run(&[
        "create",
        "again.tbox",
        "d.tbox",
        "--delete-source",
        "-x",
        "*.txt",
    ]);
    assert_eq!(
        (run.code, run.err.as_str()),
        (0, ""),
        "nothing was left out by the pattern"
    );
}

#[test]
fn originals_stay_if_the_archive_goes_to_standard_output() {
    let place = Place::with_archive();
    place.write("src/a.txt", "a");
    for call in [
        &["create", "-o", "-", "-f", "tbox", "src", "--delete-source"][..],
        &["convert", "a.tbox", "-o", "-", "--delete-source"],
    ] {
        let run = place.run(call);
        assert_eq!((run.code, run.out.as_str()), (2, ""), "{}", run.err);
    }
    assert_eq!(place.read("src/a.txt"), "a");
    assert!(place.path("a.tbox").exists());
}

#[test]
fn passwords() {
    let place = Place::new();
    place.write("a.txt", "secret content");
    let create = ["create", "a.tbox", "a.txt", "--password-env", "PW"];
    let e = place.run(&create).fails(2);
    assert!(e.contains("PW"), "{e}");
    assert_eq!(place.run_with_env(&create, "PW", "비밀 1").code, 0);
    assert!(
        !fs::read(place.path("a.tbox"))
            .unwrap()
            .windows(6)
            .any(|w| w == b"secret")
    );
    assert_eq!(place.data(&["info", "a.tbox"])["encrypted"], true);

    // Never a question, but a hint.
    let e = place.run(&["test", "a.tbox"]).fails(6);
    assert!(e.contains("--password-env"), "{e}");
    let error = place.error(&["x", "a.tbox", "-o", "out"]);
    assert_eq!(
        (&error["code"], &error["path"]),
        (&json!("password_required"), &json!("a.tbox"))
    );
    assert!(error["hint"].as_str().unwrap().contains("--password-env"));
    assert!(!place.path("out").exists());
    assert_eq!(
        place.error(&["test", "a.tbox", "-p", "wrong"])["code"],
        "wrong_password"
    );

    place.write("pw", "비밀 1\r\nsecond line");
    place.run(&["test", "a.tbox", "--password-file", "pw"]).ok();
    place.run(&["test", "a.tbox", "-p", "비밀 1"]).ok();
    place.run(&["test", "a.tbox", "-p비밀 1"]).ok();
    let run = place.run_with_input(
        &["test", "a.tbox", "--password-stdin"],
        "비밀 1\n".as_bytes(),
    );
    assert_eq!(run.code, 0, "{run:?}");
    let e = place
        .run(&["test", "a.tbox", "-p", "x", "--password-env", "PW"])
        .fails(2);
    assert!(e.contains("cannot be used with"), "{e}");
    place.run(&["create", "b.tbox", "a.txt", "-p", ""]).fails(2);

    // Saved ones are only used if that is wanted, since nobody is watching.
    let add = ["password", "add", "work", "--password-file", "pw"];
    assert_eq!(place.run(&add).ok(), "The password \"work\" is saved.\n");
    assert_eq!(place.run(&["password", "list"]).ok(), "work\n");
    place.run(&["test", "a.tbox"]).fails(6);
    place.run(&["test", "a.tbox", "--saved-passwords"]).ok();
    assert_eq!(
        place.data(&["password", "remove", "work"])["names"],
        json!([])
    );
    place.run(&["password", "remove", "work"]).fails(3);
}

#[test]
fn encrypted_archives_can_be_skipped() {
    let place = Place::with_archive();
    place.data(&["create", "locked.tbox", "a.tbox", "-p", "x"]);
    let args = [
        "x",
        "--each",
        "locked.tbox",
        "a.tbox",
        "-o",
        "out",
        "--on-encrypted",
        "skip",
    ];
    let document = check_document(finish(
        place.command(&[&args[..], &["--json"]].concat()),
        None,
    ));
    assert_eq!(document["ok"], true);
    assert_eq!(document["data"]["archives"][0]["extracted"], false);
    assert_eq!(
        document["data"]["archives"][0]["error"]["code"],
        "password_required"
    );
    assert_eq!(place.files("out"), ["a/docs/two.txt", "a/one.txt"]);
}

#[test]
fn leaving_everything_out_is_said() {
    let place = Place::with_archive();
    place.data(&["create", "locked.tbox", "a.tbox", "-p", "x"]);
    for call in [
        &["extract", "locked.tbox"][..],
        &["test", "locked.tbox"],
        &["search", "locked.tbox", "x"],
        &["hash", "locked.tbox", "--entries"],
        &["convert", "locked.tbox", "-o", "new.tbox"],
        &["repair", "locked.tbox"],
    ] {
        let call = [call, &["--on-encrypted", "skip"]].concat();
        let document = place.json(&call);
        assert_eq!(document["ok"], true, "{document:#}");
        assert_eq!(
            document["warnings"][0]["code"], "skipped_encrypted",
            "{document:#}"
        );
        assert!(document["data"].is_object(), "{document:#}");
        let run = place.run(&call);
        assert!(run.err.contains("locked.tbox: Encrypted"), "{run:?}");
    }
}

#[test]
fn hidden_names() {
    let place = Place::with_archive();
    place.data(&["create", "h.tbox", "a.tbox", "-p", "x", "--encrypt-names"]);
    assert_eq!(
        place.error(&["list", "h.tbox"])["code"],
        "password_required"
    );
    assert_eq!(
        place.run(&["list", "h.tbox", "--names", "-p", "x"]).ok(),
        "a.tbox\n"
    );
    let e = place
        .run(&["create", "n.tbox", "a.tbox", "--encrypt-names"])
        .fails(2);
    assert!(e.contains("password"), "{e}");
}

#[test]
fn standard_input_and_output() {
    let place = Place::with_archive();
    let archive = fs::read(place.path("a.tbox")).unwrap();
    let run = place.run_with_input(&["list", "-", "--names"], &archive);
    assert_eq!(
        (run.code, run.out.as_str()),
        (0, "one.txt\ndocs/two.txt\n"),
        "{run:?}"
    );
    let run = place.run_with_input(&["x", "-", "-o", "out"], &archive);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(place.files("out/stdin"), ["docs/two.txt", "one.txt"]);
    let run = place.run_with_input(&["test", "-", "--password-stdin"], &archive);
    assert_eq!(run.code, 2, "{run:?}");

    let run = place.run(&["create", "-", "a.tbox", "-f", "testbox"]);
    assert_eq!((run.code, run.err.as_str()), (0, ""));
    place.write("piped.tbox", &run.raw);
    assert_eq!(
        place.run(&["list", "piped.tbox", "--names"]).ok(),
        "a.tbox\n"
    );
    place.run(&["create", "-", "a.tbox"]).fails(2);
    let e = place.error(&["create", "-", "a.tbox", "-f", "testbox"]);
    assert_eq!(e["code"], "invalid_argument");
    let run = place.run_with_input(&["convert", "-", "--to", "testbox", "-o", "-"], &archive);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
    assert_eq!(run.raw, archive);
    let run = place.run_with_input(&["hash", "-", "-a", "crc32"], b"abc");
    assert_eq!(run.out, "352441c2  -\n");
}

#[test]
fn editing() {
    let place = Place::with_archive();
    place.write("new.txt", "new");
    place.write("one.txt", "replaced");
    let out = place.run(&["add", "a.tbox", "new.txt", "one.txt"]).ok();
    assert_eq!(out, "a.tbox: 1 added, 1 replaced\n");
    let out = place
        .run(&["rename", "a.tbox", "docs", "문서", "new.txt", "문서/"])
        .ok();
    assert_eq!(out, "a.tbox: 2 renamed\n");
    let data = place.data(&["delete", "a.tbox", "문서/two.txt", "--backup"]);
    assert_eq!(data["deleted"], json!(["문서/two.txt"]));
    assert_eq!(
        (&data["changed"], &data["backed_up"]),
        (&json!(true), &json!(true))
    );
    assert!(place.state("trash/a.tbox").exists());
    place.run(&["mkdir", "a.tbox", "empty/folder"]).ok();
    let names = place
        .run(&["list", "a.tbox", "--names", "--sort", "name"])
        .ok();
    assert_eq!(names, "empty/folder/\none.txt\n문서/new.txt\n");
    assert_eq!(place.run(&["cat", "a.tbox", "one.txt"]).ok(), "replaced");

    for option in [["--method", "nonsense"], ["--encryption", "nonsense"]] {
        let e = place.error(&["add", "a.tbox", "new.txt", option[0], option[1]]);
        assert_eq!(e["code"], "invalid_argument", "{e}");
        assert!(e["message"].as_str().unwrap().contains("nonsense"), "{e}");
    }

    let e = place.run(&["rename", "a.tbox", "one.txt"]).fails(2);
    assert!(e.contains("OLD"), "{e}");
    let e = place.error(&["delete", "a.tbox", "nothing"]);
    assert_eq!(
        (&e["code"], &e["path"]),
        (&json!("not_found"), &json!("a.tbox"))
    );
    let e = place.error(&["add", "missing.tbox", "new.txt"]);
    assert!(
        e["hint"].as_str().unwrap().contains("babydeer create"),
        "{e}"
    );
}

#[test]
fn comments() {
    let place = Place::with_archive();
    let run = place.run(&["comment", "a.tbox"]);
    assert_eq!((run.code, run.out.as_str()), (0, ""));
    assert!(run.err.contains("no comment"), "{run:?}");
    place.run(&["comment", "a.tbox", "안녕\x1b[1m"]).ok();
    assert_eq!(place.run(&["comment", "a.tbox"]).ok(), "안녕\\u{1b}[1m\n");
    assert_eq!(place.data(&["comment", "a.tbox"])["comment"], "안녕\x1b[1m");
    place.write("text", "from a file");
    place.run(&["comment", "a.tbox", "--file", "text"]).ok();
    assert!(
        place
            .run(&["info", "a.tbox"])
            .ok()
            .ends_with("\nfrom a file\n")
    );
    let data = place.data(&["comment", "a.tbox", "--remove"]);
    assert_eq!(
        (&data["changed"], data.get("comment")),
        (&json!(true), None)
    );
}

#[test]
fn convert() {
    let place = Place::with_archive();
    let out = place.run(&["convert", "a.tbox", "-o", "b.tbox"]).ok();
    assert!(out.starts_with("a.tbox -> b.tbox ("), "{out}");
    let data = place.data(&[
        "convert", "a.tbox", "b.tbox", "--to", "testbox", "-o", "out",
    ]);
    assert_eq!(
        data["archives"][1]["outputs"][0],
        place.path("out/b.tbox").to_str().unwrap()
    );
    assert_eq!(place.files("out"), ["a.tbox", "b.tbox"]);
    // The original is not replaced by accident.
    place
        .run(&["convert", "a.tbox", "--to", "testbox"])
        .fails(7);

    // The test format knows only a cipher that is easy to break.
    let run = place.run(&["convert", "a.tbox", "-o", "c.tbox", "--new-password", "x"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.starts_with("Note: c.tbox: "), "{run:?}");
    place.run(&["test", "c.tbox"]).fails(6);
    let change = [
        "convert",
        "c.tbox",
        "-p",
        "x",
        "--new-password",
        "",
        "-o",
        "d.tbox",
    ];
    assert_eq!(place.data(&change)["archives"][0]["encrypted"], false);
    place.run(&["test", "d.tbox"]).ok();
    let e = place
        .run(&["convert", "a.tbox", "-o", "e.unknown"])
        .fails(2);
    assert!(e.contains("e.unknown"), "{e}");
    place
        .run(&["convert", "a.tbox", "-o", "e.tbox", "-x", "*.txt"])
        .ok();
    assert_eq!(place.run(&["list", "e.tbox", "--names"]).ok(), "");
}

#[test]
fn split_and_join() {
    let place = Place::new();
    place.write("data", babydeer_core::testing::Rng(1).bytes(150_000));
    let data = place.data(&["create", "a.tbox", "data", "-v", "64K"]);
    let outputs = data["archives"][0]["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 3);
    let first = outputs[0].as_str().unwrap();
    place.run(&["test", first]).ok();
    place.run(&["join", first, "-o", "whole.tbox"]).ok();
    let out = place
        .run(&["split", "whole.tbox", "-v", "100K", "-o", "parts/"])
        .ok();
    assert!(out.contains("in 2 parts"), "{out}");
    assert_eq!(place.files("parts").len(), 2);
    fs::remove_file(outputs[1].as_str().unwrap()).unwrap();
    let e = place.error(&["test", first]);
    assert_eq!(e["code"], "missing_volume");
}

#[test]
fn hash() {
    let place = Place::with_archive();
    place.write("abc", "abc");
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(place.run(&["hash", "abc"]).ok(), format!("{sha}  abc\n"));
    let out = place.run(&["hash", "abc", "-a", "md5,crc32"]).ok();
    assert_eq!(
        out,
        "MD5 (abc) = 900150983cd24fb0d6963f7d28e17f72\nCRC32 (abc) = 352441c2\n"
    );
    let data = place.data(&["hash", "a.tbox", "--entries", "-a", "crc32"]);
    assert_eq!(paths(&data["sums"]), ["one.txt", "docs/two.txt"]);
    assert_eq!(data["sums"][0]["archive"], "a.tbox");

    place.write("SUMS", format!("{sha}  abc\n{sha}  a.tbox\n{sha}  gone\n"));
    let run = place.run(&["hash", "--check", "SUMS"]);
    assert_eq!((run.code, run.out.as_str()), (1, "abc: OK\n"), "{run:?}");
    assert!(
        run.err.contains("a.tbox: ") && run.err.contains("gone: "),
        "{run:?}"
    );
    place.write("GOOD", format!("SHA256 (abc) = {sha}\n"));
    assert_eq!(place.run(&["hash", "-c", "GOOD"]).ok(), "abc: OK\n");
    let e = place.run(&["hash", "abc", "-a", "sha7"]).fails(2);
    assert!(e.contains("sha512"), "{e}");
}

#[test]
fn lists_of_checksums_for_every_name_and_encoding() {
    let place = Place::new();
    place.write("d/abc", "abc");
    #[cfg(unix)]
    place.write("d/two\nlines \\n", "abc");
    let list = place.path("d/SUMS");
    for algorithms in ["sha256", "md5,crc32"] {
        // As a shell does it: the list is there before its content.
        let mut command = place.command(&["hash", "-a", algorithms, "d"]);
        let status = command.stdout(fs::File::create(&list).unwrap()).status();
        assert!(status.unwrap().success());
        let text = place.read("d/SUMS").replace(" d/", " ").replace("(d/", "(");
        assert!(!text.contains("SUMS"), "{text}");
        place.write("d/SUMS", &text);
        let data = place.data(&["hash", "--check", "d/SUMS"]);
        assert_eq!(data["files"], text.lines().count());
        let wide: Vec<u8> = [0xfeff]
            .into_iter()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        place.write("d/SUMS", wide);
        assert_eq!(
            place.data(&["hash", "--check", "d/SUMS"])["files"],
            data["files"]
        );
    }
}

#[test]
fn formats() {
    let place = Place::new();
    let out = place.run(&["formats"]).ok();
    assert!(out.contains("testbox") && out.contains("tbox"), "{out}");
    let data = place.data(&["formats", "--writable"]);
    let formats = data["formats"].as_array().unwrap();
    assert!(formats.iter().all(|f| f["writable"] == true));
    let ours = formats.iter().find(|f| f["id"] == "testbox").unwrap();
    assert_eq!(
        ours["create"]["encryption"],
        json!([{"id": "toy", "name": "Toy", "weak": true}])
    );
    assert!(place.run(&["formats", "tbox"]).ok().contains("Test Box"));
    place.run(&["formats", "nothing"]).fails(2);
}

#[test]
fn config() {
    let place = Place::new();
    let out = place.run(&["config"]).ok();
    assert!(
        out.lines()
            .any(|l| l.starts_with("extract.conflicts ") && l.ends_with(" ask")),
        "{out}"
    );
    let out = place
        .run(&["config", "set", "extract.conflicts", "rename"])
        .ok();
    assert_eq!(out, "extract.conflicts = rename\n");
    assert_eq!(
        place.run(&["config", "get", "extract.conflicts"]).ok(),
        "rename\n"
    );
    place
        .run(&["config", "set", "create.volumeSize", "25M"])
        .ok();
    assert_eq!(
        place.data(&["config", "get", "create.volumeSize"])["settings"]["create.volumeSize"],
        25 << 20
    );
    place.run(&["config", "unset", "extract.conflicts"]).ok();
    assert_eq!(
        place.run(&["config", "get", "extract.conflicts"]).ok(),
        "ask\n"
    );
    let e = place
        .run(&["config", "set", "extract.conflict", "ask"])
        .fails(2);
    assert!(e.contains("extract.conflicts"), "{e}");
    place.run(&["config", "set", "create.level", "11"]).fails(2);
    let path = place.run(&["config", "path"]).ok();
    assert_eq!(
        path.trim_end(),
        place.state("config.json").to_str().unwrap()
    );

    // A damaged file is no reason to stop working.
    fs::write(place.state("config.json"), "{").unwrap();
    let document = place.json(&["config", "get", "theme"]);
    assert_eq!(document["ok"], true);
    assert_eq!(document["warnings"][0]["code"], "settings_damaged");
}

#[test]
fn setup() {
    let place = Place::new();
    let e = place.run(&["setup"]).fails(2);
    assert!(e.contains("--defaults"), "{e}");
    let state = place.data(&["setup", "--status"]);
    let questions = state["questions"].as_array().unwrap();
    let ids: Vec<_> = questions
        .iter()
        .map(|q| q["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["language", "files", "click", "menu", "format", "terminal"]
    );
    assert_eq!(questions[1]["current"], "none");

    let answers = json!({"files": ["zip"], "menu": true, "language": "ko"}).to_string();
    let run = place.run_with_input(&["setup", "--answers", "-"], answers.as_bytes());
    assert_eq!(run.code, 0, "{run:?}");
    assert!(
        run.out.contains("File types") && run.out.contains("done"),
        "{run:?}"
    );
    let state = place.data(&["setup", "--status"]);
    assert_eq!(state["file_types"][0]["ours"], true);
    assert_eq!(state["file_types"][1]["ours"], false);
    assert_eq!(state["questions"][3]["current"], "yes");
    // From now on in the chosen language.
    let e = place.run(&["list", "missing.tbox"]).fails(3);
    assert!(e.contains("찾을 수 없어요"), "{e}");
    let out = place.run(&["--lang", "en", "setup", "--status"]).ok();
    assert!(out.contains("Right-click menu  Yes"), "{out}");

    let run = place.run_with_input(&["setup", "--answers", "-"], b"{\"menus\": true}");
    assert_eq!(run.code, 2, "{run:?}");
    place.run(&["--lang", "en", "setup", "--defaults"]).ok();
    let state = place.data(&["setup", "--status"]);
    assert_eq!(state["questions"][1]["current"], "common");
    let e = place.run(&["--lang", "en", "setup", "--undo"]).fails(2);
    assert!(e.contains("--yes"), "{e}");
    place.run(&["setup", "--undo", "-y"]).ok();
    assert_eq!(
        place.data(&["setup", "--status"])["questions"][1]["current"],
        "none"
    );
}

#[test]
fn describing_itself() {
    let place = Place::new();
    let read = |args: &[&str]| -> Value { serde_json::from_str(&place.run(args).ok()).unwrap() };
    let index = place.run(&["schema"]).ok();
    // Agents see only the beginning of long outputs.
    assert!(index.len() < 12_000, "{}", index.len());
    let index: Value = serde_json::from_str(&index).unwrap();
    assert_eq!(place.data(&["schema"]), index);
    let commands = index["commands"].as_array().unwrap();
    let names: Vec<_> = commands
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"extract") && names.contains(&"password"),
        "{names:?}"
    );
    let codes = index["exit_codes"].as_array().unwrap();
    assert!(
        codes
            .iter()
            .any(|c| c["code"] == 6 && c["errors"][1] == "wrong_password")
    );
    let warnings = index["warning_codes"].as_array().unwrap();
    assert!(warnings.contains(&json!("skipped_symlink")));

    for name in names {
        let command = read(&["schema", name]);
        assert_eq!(command["name"], name);
        assert!(
            !command["description"].as_str().unwrap().is_empty(),
            "{name}"
        );
        let usage = command["usage"].as_str().unwrap();
        assert!(usage.starts_with(&format!("babydeer {name}")), "{usage}");
        let prints_data = !["schema", "guide", "completions", "help"].contains(&name);
        assert_eq!(command["data"].is_object(), prints_data, "{name}");
        for option in command["options"].as_array().into_iter().flatten() {
            assert!(
                !option["description"].as_str().unwrap().is_empty(),
                "{option}"
            );
        }
    }
    let list = read(&["schema", "list"]);
    let options = list["options"].as_array().unwrap();
    let sort = options.iter().find(|o| o["name"] == "--sort").unwrap();
    assert_eq!(
        (&sort["value"], &sort["default"]),
        (&json!("BY"), &json!("archive"))
    );
    assert_eq!(sort["values"][1]["value"], "name");
    assert_eq!(
        read(&["schema", "--all"])["details"]
            .as_array()
            .unwrap()
            .len(),
        commands.len()
    );
    place.run(&["schema", "nothing"]).fails(2);

    let page = place.run(&["help", "--man", "extract"]).ok();
    assert!(page.contains(".TH babydeer-extract 1"), "{page}");
    assert!(
        place.data(&["guide"])["text"]
            .as_str()
            .unwrap()
            .contains("--json")
    );
    assert!(place.run(&["guide"]).ok().contains("--json"));
    assert!(
        place
            .run(&["completions", "bash"])
            .ok()
            .contains("babydeer")
    );
    let help = place.run(&["help", "--all"]).ok();
    assert!(
        help.contains("--strip-components") && help.contains("Exit codes"),
        "{help}"
    );
    let help = place.run(&["help", "create"]).ok();
    assert_eq!(help, place.run(&["create", "--help"]).ok());
    let korean = place.run(&["--lang", "ko", "extract", "--help"]).ok();
    assert!(korean.contains("사용법:"), "{korean}");
}

#[test]
fn names_from_a_list() {
    let place = Place::with_archive();
    place.write("list", "one.txt\r\ndocs/\n\n");
    let list = ["x", "a.tbox", "-o", "out", "--entries-from", "list"];
    assert_eq!(place.data(&list)["files"], 2);
    let run = place.run_with_input(
        &["create", "b.tbox", "--files-from", "-", "-0"],
        b"out\0list\0",
    );
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(place.data(&["list", "b.tbox"])["files"], 3);
    // An empty list means nothing, not everything.
    for command in [
        &["x", "a.tbox"][..],
        &["delete", "a.tbox"],
        &["cat", "a.tbox"],
    ] {
        let run = place.run_with_input(&[command, &["--entries-from", "-"]].concat(), b"");
        assert_eq!(run.code, 2, "{command:?}: {run:?}");
    }
    assert_eq!(place.data(&["list", "a.tbox"])["files"], 2);
}

/// Clients cut off long outputs, so the numbers come first and lists have an end.
#[test]
fn long_results_are_cut() {
    let place = Place::new();
    for i in 0..120 {
        place.write(&format!("many/{i:03}.txt"), "x");
    }
    place.run(&["create", "a.tbox", "many", "--contents"]).ok();
    let out = place
        .run(&["x", "a.tbox", "-o", "out", "--folder", "never", "--json"])
        .ok();
    let document: Value = serde_json::from_str(&out).unwrap();
    let archive = &document["data"]["archives"][0];
    assert_eq!(archive["output_count"], 120);
    assert_eq!(archive["outputs"].as_array().unwrap().len(), 100);
    assert!(out.find("\"warnings\"") < out.find("\"data\""), "{out}");
    let deleted = place.data(&["delete", "a.tbox", "0*"]);
    assert_eq!(
        (&deleted["deleted_count"], &deleted["deleted"][99]),
        (&json!(100), &json!("099.txt"))
    );
}

#[test]
fn the_name_of_the_command_is_known_after_mistakes_as_well() {
    let place = Place::with_archive();
    for (call, name) in [
        (&["hash", "a.tbox", "--nonsense"][..], "hash"),
        (&["-C", ".", "x", "a.tbox", "--nonsense"], "extract"),
        (&["e", "--nonsense"], "extract"),
        (&["nonsense"], ""),
    ] {
        assert_eq!(place.json(call)["command"], name, "{call:?}");
    }
    let help = place.json(&["extract", "--help"]);
    assert_eq!(
        (&help["command"], &help["ok"]),
        (&"help".into(), &true.into())
    );
    let version = place.data(&["--version"]);
    assert!(version["text"].as_str().unwrap().starts_with("babydeer "));
}

#[cfg(unix)]
#[test]
fn nobody_listening_does_not_make_a_failure_a_success() {
    let place = Place::with_archive();
    let whole = fs::read(place.path("a.tbox")).unwrap();
    place.write("cut.tbox", &whole[..whole.len() - 4]);
    for more in [&[][..], &["--json"]] {
        for (archive, fails) in [("a.tbox", false), ("cut.tbox", true)] {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let mut command = place.command(&[&["test", archive, "a.tbox"], more].concat());
            let status = command
                .stdout(writer)
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert_eq!(!status.success(), fails, "{archive} {more:?}: {status}");
        }
    }
}

#[test]
fn wrong_usage() {
    let place = Place::with_archive();
    let e = place.run(&["extrat", "a.tbox"]).fails(2);
    assert!(e.contains("extract"), "{e}");
    let e = place.run(&["list", "a.tbox", "--nmaes"]).fails(2);
    assert!(e.contains("--names"), "{e}");
    let e = place.run(&["a.tbox"]).fails(2);
    assert!(e.contains("babydeer list a.tbox"), "{e}");
    let e = place.run(&["--lang", "ko", "list"]).fails(2);
    assert!(e.contains("빠진 것이 있어요"), "{e}");
    let e = place.run(&["--lang", "tlh", "list"]).fails(2);
    assert!(e.contains("tlh"), "{e}");
    let error = place.error(&["list"]);
    assert_eq!(error["code"], "invalid_argument");
    assert!(
        error["message"].as_str().unwrap().contains("ARCHIVE"),
        "{error}"
    );
    let run = place.run(&[]);
    assert_eq!((run.code, run.out.as_str()), (2, ""));
    assert!(run.err.contains("Usage"), "{run:?}");
    assert!(place.run(&["--version"]).ok().starts_with("babydeer "));
    let e = place.run(&["-C", "nowhere", "list", "a.tbox"]).fails(3);
    assert!(e.contains("nowhere"), "{e}");
    fs::create_dir(place.path("sub")).unwrap();
    place.run(&["-C", "sub", "list", "../a.tbox"]).ok();
}

#[test]
fn korean() {
    let place = Place::with_archive();
    let run = place.run(&["x", "a.tbox", "--lang", "ko"]);
    assert_eq!(run.out, "a에 파일 2개(18B)를 풀었어요\n", "{run:?}");
    if cfg!(target_os = "linux") {
        let run = place.run_with_env(&["test", "a.tbox"], "LC_ALL", "ko_KR.UTF-8");
        assert!(!run.out.is_ascii(), "{run:?}");
    }
    // Nothing is added in English if the sentence says it all.
    place.write("page.zip", "<!DOCTYPE html><html></html>");
    place.write("empty.zip", "");
    for name in ["page.zip", "empty.zip"] {
        let e = place.run(&["list", name, "--lang", "ko"]).fails(4);
        assert!(!e.contains('('), "{e}");
    }
    // JSON is in English everywhere.
    let error = place.error(&["list", "missing", "--lang", "ko"]);
    assert!(error["message"].as_str().unwrap().is_ascii());
}

/// For people, a link is a file like any other.
#[test]
fn links_are_counted_alike() {
    let place = Place::new();
    let target = "one.txt".to_owned();
    let link: (_, _, &[u8]) = ("link", EntryKind::Symlink { target }, b"");
    place.write(
        "a.tbox",
        TestBox::build(&[("one.txt", FILE, b"first"), link]),
    );
    let listed = place.run(&["list", "a.tbox"]).ok();
    assert!(listed.contains("2 files"), "{listed}");
    let extracted = place.run(&["x", "a.tbox", "--dry-run"]).ok();
    assert!(extracted.contains("2 files"), "{extracted}");
}

#[test]
fn progress_for_programs() {
    let place = Place::with_archive();
    let run = place.run(&["test", "a.tbox", "--json", "--progress", "always"]);
    let events: Vec<Value> = run
        .err
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let last = events.last().unwrap();
    assert_eq!(
        (&last["event"], &last["done_bytes"]),
        (&json!("progress"), &json!(18))
    );
    assert_eq!(last["total_bytes"], 18);
    check_document(common::Run {
        err: String::new(),
        ..run
    });
}

#[cfg(unix)]
mod unix {
    use std::{
        io::Read,
        process::Stdio,
        time::{Duration, Instant},
    };

    use rustix::process::{Pid, Signal, kill_process};

    use super::*;

    #[test]
    fn a_closed_pipe_is_no_error() {
        let place = Place::new();
        let names: Vec<String> = (0..20_000)
            .map(|i| format!("folder/file number {i}.txt"))
            .collect();
        let files: Vec<_> = names.iter().map(|n| (n.as_str(), "x")).collect();
        place.archive("a.tbox", &files);
        for args in [
            &["list", "a.tbox"][..],
            &["list", "a.tbox", "--json"],
            &["cat", "a.tbox", "**"],
        ] {
            let mut command = place.command(args);
            let mut child = command
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut some = [0; 10];
            let mut out = child.stdout.take().unwrap();
            out.read_exact(&mut some).unwrap();
            drop(out);
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(0), "{args:?}");
            assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{args:?}");
        }
    }

    #[test]
    fn interrupting_leaves_nothing_behind() {
        let place = Place::new();
        // Enough to be still busy when the signal arrives. Holes take no time to write.
        let data = fs::File::create(place.path("data")).unwrap();
        data.set_len(200 << 20).unwrap();
        let interrupt = |args: &[&str], begun: &dyn Fn() -> bool| {
            let mut command = place.command(args);
            let child = command
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let start = Instant::now();
            while !begun() && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(2));
            }
            // Another program for this would take longer than the job on a busy computer.
            let pid = Pid::from_child(&child);
            kill_process(pid, Signal::INT).unwrap();
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(130), "{output:?}");
        };
        let more_than = |count: usize| {
            let folder = place.path("");
            move || fs::read_dir(&folder).unwrap().count() > count
        };
        interrupt(&["create", "a.tbox", "data"], &more_than(1));
        assert_eq!(place.files(""), ["data"]);
        place.run(&["create", "a.tbox", "data"]).ok();
        interrupt(&["x", "a.tbox", "-o", "out"], &|| {
            place.path("out").exists()
        });
        assert_eq!(place.files(""), ["a.tbox", "data"]);
    }
    /// Whoever is at the other end of standard input may keep it open for good.
    #[test]
    fn standard_input_that_stays_open() {
        let place = Place::with_archive();
        let start = |args: &[&str]| {
            let mut command = place.command(args);
            command.stdin(Stdio::piped()).stdout(Stdio::piped());
            command.stderr(Stdio::piped()).spawn().unwrap()
        };
        let waiting = start(&["list", "-", "--json"]);
        std::thread::sleep(Duration::from_millis(500));
        kill_process(Pid::from_child(&waiting), Signal::INT).unwrap();
        let mut waiting = waiting;
        let input = waiting.stdin.take();
        let output = waiting.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(130), "{output:?}");
        let document: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(document["error"]["code"], "cancelled");
        drop(input);

        let mut child = start(&["test", "a.tbox", "--password-stdin"]);
        let mut input = child.stdin.take().unwrap();
        std::io::Write::write_all(&mut input, b"secret\n").unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        drop(input);
    }
}

#[test]
fn self_extracting_programs() {
    let place = Place::with_archive();
    place.write("one.txt", "one");
    let e = place.run(&["create", "a.zip", "one.txt", "--sfx"]).fails(2);
    assert!(e.contains(".exe"), "{e}");
    let e = place
        .run(&["create", "a.zip", "one.txt", "--sfx-title", "Photos"])
        .fails(2);
    assert!(e.contains("--sfx"), "{e}");
    let args = ["create", "a.exe", "one.txt", "--sfx", "--sfx-run", "x.txt"];
    let error = place.error(&args);
    // This build may be without the program for Windows.
    let codes = [json!("invalid_argument"), json!("unsupported_operation")];
    assert!(codes.contains(&error["code"]), "{error}");
    assert_eq!(place.files("").len(), 2);
}
