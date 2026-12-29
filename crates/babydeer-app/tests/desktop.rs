//! The desktop interface with real files, used as the window uses it.

mod common;
#[path = "common/desktop.rs"]
mod support;

use std::{
    ffi::OsString,
    fs,
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use babydeer_app::{
    desktop::{
        ArchiveView, Desktop, Intent, JobEvent, JobRequest, NoPreview, Opened, Outcome, Preview,
    },
    options::{ConflictPolicy, FolderMode},
    settings::{Destination, DoubleClick, Preset, Settings},
};
use babydeer_core::{ErrorCode, Result, testing::TestBox};
use common::{FILE, Place, options};
use serde_json::{Value, json};
use support::{TestHost, desktop, done, from_window, run};

fn try_open(desktop: &Desktop, path: &Path, password: Option<&str>) -> Result<ArchiveView> {
    let request = json!({"path": path, "password": password, "encoding": null});
    desktop.open(&from_window(request))
}

fn open(desktop: &Desktop, path: &Path) -> ArchiveView {
    try_open(desktop, path, None).unwrap()
}

fn names(desktop: &Desktop, archive: u64, folder: &str) -> Vec<String> {
    let rows = desktop.list(archive, folder).unwrap();
    rows.into_iter().map(|row| row.name).collect()
}

fn extract(archives: &[&Path], destination: Option<&Path>) -> Value {
    json!({
        "kind": "extract", "archives": archives, "entries": null, "base": null,
        "destination": destination, "folder": "smart", "conflicts": "rename",
        "password": null, "encoding": null, "openFolder": false, "trashArchive": false,
    })
}

fn create(inputs: &[&Path], output: &Path, format: &str, password: Option<&str>) -> Value {
    let mut options = json!(options());
    options["format"] = json!(format);
    json!({
        "kind": "create", "inputs": inputs, "output": output, "each": false,
        "options": options, "password": password, "comment": null, "exclude": [],
        "selfExtracting": null, "conflicts": "rename",
    })
}

fn edit(archive: u64, change: Value) -> Value {
    json!({"kind": "edit", "archive": archive, "change": change})
}

fn change_settings(desktop: &Desktop, change: impl FnOnce(&mut Settings)) {
    let mut settings = desktop.app().settings().0;
    change(&mut settings);
    desktop.save_settings(&settings).unwrap();
}

#[test]
fn open_filter_includes_split_archives_and_optical_images_without_changing_save_names() {
    let place = Place::with_all_formats();
    let (desktop, _host) = desktop(&place.app);
    let open = desktop.extensions(None);
    for extension in [
        "001", "i00", "bin", "mdf", "mds", "lcd", "cue", "ccd", "nrg", "iso",
    ] {
        assert!(open.contains(&extension), "{extension}");
    }
    assert!(!open.contains(&"002"));
    assert_eq!(desktop.extensions(Some("zip")), ["zip"]);
    assert!(!desktop.extensions(Some("7z")).contains(&"001"));
}

#[test]
fn first_volumes_are_recognised_by_name_for_opening() {
    let place = Place::with_all_formats();
    let (desktop, _host) = desktop(&place.app);
    let paths =
        ["backup.7z.001", "backup.7z.002", ".001"].map(|name| place.write(name, "fragment"));
    let inspected = desktop.inspect(&paths);
    let archives: Vec<_> = inspected.iter().map(|file| file.archive).collect();
    assert_eq!(archives, [true, false, false]);
}

#[test]
fn an_archive_in_another_one() {
    let place = Place::with_all_formats();
    let (desktop, host) = desktop(&place.app);
    let inner = TestBox::build(&[("a/1.txt", FILE, b"one"), ("a/2.txt", FILE, b"two")]);
    let middle = TestBox::build(&[("deep/inner.zip", FILE, inner.as_slice())]);
    let outer = place.write(
        "outer.tbox",
        TestBox::build(&[("dir/middle.zip", FILE, middle.as_slice())]),
    );
    let outside = open(&desktop, &outer);
    assert!(outside.details.can_edit && outside.details.inside.is_empty());
    let opened = desktop
        .open_entry(outside.id, "dir/middle.zip", false)
        .unwrap();
    assert_eq!(opened, Opened::Opened);
    let path = host.archives.lock().unwrap().pop().unwrap();
    assert_eq!(path, outer.join("dir").join("middle.zip"));

    let path = path.join("deep").join("inner.zip");
    let inside = open(&desktop, &path);
    assert_eq!(inside.details.name, "inner.zip");
    assert_eq!(inside.details.inside, ["outer.tbox", "middle.zip"]);
    assert_eq!(inside.details.path, path);
    assert!(!inside.details.can_edit && !inside.details.can_comment);
    assert_eq!(names(&desktop, inside.id, "a"), ["1.txt", "2.txt"]);

    // What comes out of it goes next to the outermost one.
    assert_eq!(desktop.suggest_destination(&path), place.path(""));
    let result = done(&desktop, extract(&[&path], None));
    assert_eq!(result.outputs, [place.path("a")]);
    assert_eq!(place.read("a/2.txt"), "two");
    let paths: Vec<_> = desktop.recent().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [outer], "only files are remembered");

    let change = json!({"kind": "delete", "entries": ["a/1.txt"]});
    let (result, _) = run(&desktop, edit(inside.id, change), &[]);
    assert_eq!(result.outcome, Outcome::Failed);
    assert_eq!(result.error.unwrap().code, "unsupported_operation");
    let missing = outside.details.path.join("dir/other.zip");
    let e = try_open(&desktop, &missing, None).unwrap_err();
    assert_eq!(e.code(), ErrorCode::NotFound);
}

#[test]
fn an_archive_is_changed_while_it_is_open() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let archive = place.archive("a.tbox", &[("d/1.txt", "one"), ("2.txt", "two")]);
    let before = open(&desktop, &archive);
    place.write("new/3.txt", "three");
    place.write("new/.DS_Store", "junk");
    place.write("new/x.tmp", "left out");
    change_settings(&desktop, |s| s.create.exclude = vec!["*.tmp".into()]);
    let add = json!({
        "kind": "add", "files": [place.path("new")], "folder": "d", "options": options(),
    });
    let result = done(&desktop, edit(before.id, add));
    assert_eq!((result.files, result.outputs.len()), (2, 0));
    let rename = json!({"kind": "rename", "entry": "d/1.txt", "name": "first.txt"});
    assert_eq!(done(&desktop, edit(before.id, rename)).files, 1);
    let folder = json!({"kind": "create-folder", "path": "empty"});
    done(&desktop, edit(before.id, folder));
    let comment = json!({"kind": "comment", "text": "hello"});
    done(&desktop, edit(before.id, comment));

    // The window shows what it knows until it opens the archive again.
    assert_eq!(names(&desktop, before.id, "d"), ["1.txt"]);
    let preview = desktop.preview(before.id, "2.txt").unwrap_err();
    assert_eq!(preview.code(), ErrorCode::NotFound);
    let after = open(&desktop, &archive);
    assert_eq!(names(&desktop, after.id, "d"), ["new", "first.txt"]);
    assert_eq!(names(&desktop, after.id, "d/new"), ["3.txt"]);
    assert_eq!(after.details.comment.as_deref(), Some("hello"));
    desktop.close(before.id);
    let e = desktop.list(before.id, "").unwrap_err();
    assert_eq!(e.code(), ErrorCode::InvalidArgument);
    assert_eq!(e.message(), format!("archive {} is not open", before.id));

    let e = desktop.list(after.id, "nowhere").unwrap_err();
    assert_eq!(
        (e.code(), e.entry()),
        (ErrorCode::NotFound, Some("nowhere"))
    );
    assert_eq!(desktop.folders(after.id, "nowhere").unwrap(), []);
    let folders = desktop.folders(after.id, "").unwrap();
    let folders: Vec<_> = folders.iter().map(|f| (f.path.as_str(), f.more)).collect();
    assert_eq!(folders, [("d", true), ("empty", false)]);
}

#[test]
fn passwords_are_set_changed_and_removed() {
    let place = Place::with_all_formats();
    let (desktop, _host) = desktop(&place.app);
    let file = place.write("letter.txt", "Dear Mina, ".repeat(50));
    for (format, hides_names) in [("zip", false), ("7z", true)] {
        let archive = place.path(&format!("a.{format}"));
        done(&desktop, create(&[&file], &archive, format, None));
        let plain = open(&desktop, &archive);
        let method = plain.details.methods.clone();
        let password = |password: Option<&str>| {
            json!({
                "kind": "password", "password": password, "cipher": null,
                "encryptNames": hides_names,
            })
        };
        assert_eq!(
            done(&desktop, edit(plain.id, password(Some("first")))).files,
            1
        );
        // The process has learnt the password with the change.
        let locked = open(&desktop, &archive);
        assert!(locked.details.encrypted);
        assert_eq!(locked.details.names_encrypted, hides_names);
        assert!(
            locked.details.methods[0].contains("AES-256"),
            "{:?}",
            locked.details.methods
        );
        let Preview::Text { text, .. } = desktop.preview(locked.id, "letter.txt").unwrap() else {
            panic!("there is no text");
        };
        assert!(text.starts_with("Dear Mina"));
        let e = try_open(&desktop, &archive, Some("wrong")).unwrap_err();
        assert_eq!(e.code(), ErrorCode::WrongPassword, "{format}");

        // Another process does not know it.
        let stranger = place_desktop(&place);
        if hides_names {
            let e = try_open(&stranger, &archive, None).unwrap_err();
            assert_eq!(e.code(), ErrorCode::PasswordRequired);
        } else {
            let id = open(&stranger, &archive).id;
            let reason = NoPreview::Encrypted;
            assert_eq!(
                stranger.preview(id, "letter.txt").unwrap(),
                Preview::None { reason }
            );
            let e = stranger.open_entry(id, "letter.txt", false).unwrap_err();
            assert_eq!(
                (e.code(), e.entry()),
                (ErrorCode::PasswordRequired, Some("letter.txt"))
            );
        }
        let id = try_open(&stranger, &archive, Some("first")).unwrap().id;
        assert!(matches!(
            stranger.preview(id, "letter.txt").unwrap(),
            Preview::Text { .. }
        ));

        done(&desktop, edit(locked.id, password(Some("second"))));
        assert!(try_open(&desktop, &archive, Some("first")).is_err());
        let again = open(&desktop, &archive);
        done(&desktop, edit(again.id, password(None)));
        let open = open(&stranger, &archive);
        assert!(!open.details.encrypted);
        assert_eq!(
            open.details.methods, method,
            "the compression stays the same"
        );
    }
}

/// The same computer after a restart of the program.
fn place_desktop(place: &Place) -> Desktop {
    let engine = babydeer_formats::engine();
    let app = babydeer_app::App::in_folder(engine, &place.path("state"));
    support::desktop(&app).0
}

#[test]
fn an_entry_is_changed_by_its_program() {
    let place = Place::new();
    let (desktop, host) = desktop(&place.app);
    let archive = place.archive("a.tbox", &[("d/notes.txt", "old"), ("d/run.sh", "echo")]);
    let first = open(&desktop, &archive).id;
    desktop.open_entry(first, "d/notes.txt", false).unwrap();
    let [file] = host.opened().try_into().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "old");
    assert_eq!(file.file_name().unwrap(), "notes.txt");
    // Without a change it is the same file the next time.
    desktop.open_entry(first, "d/notes.txt", false).unwrap();
    assert_eq!(host.opened(), [file.as_path()]);

    let update = |id: u64, entry: &str| edit(id, json!({"kind": "update", "entries": [entry]}));
    fs::write(&file, "new").unwrap();
    assert_eq!(host.change(), Some((first, "d/notes.txt".to_owned())));
    let again = open(&desktop, &archive).id;
    desktop.close(first);
    assert_eq!(done(&desktop, update(again, "d/notes.txt")).files, 1);
    let id = open(&desktop, &archive).id;
    let text = desktop.preview(id, "d/notes.txt").unwrap();
    assert!(matches!(text, Preview::Text { text, .. } if text == "new"));

    // The entry gets another name while the program is still open.
    let rename = json!({"kind": "rename", "entry": "d", "name": "e"});
    done(&desktop, edit(id, rename));
    fs::write(&file, "newer").unwrap();
    // The window knows all numbers its archive has had.
    assert_eq!(host.change(), Some((first, "e/notes.txt".to_owned())));
    let id = open(&desktop, &archive).id;
    done(&desktop, update(id, "e/notes.txt"));
    // Somebody else has replaced the entry, so the file is of no use any more.
    let replacement = place.write("notes.txt", "from elsewhere");
    let id = open(&desktop, &archive).id;
    let add = json!({
        "kind": "add", "files": [replacement], "folder": "e", "options": options(),
    });
    done(&desktop, edit(id, add));
    let id = open(&desktop, &archive).id;
    desktop.open_entry(id, "e/notes.txt", false).unwrap();
    let [other] = host.opened().try_into().unwrap();
    assert_eq!(fs::read_to_string(&other).unwrap(), "from elsewhere");
    let (result, _) = run(&desktop, update(id, "e/run.sh"), &[]);
    assert_eq!(result.error.unwrap().code, "not_found");

    // Programs do not start by accident.
    let expected = Opened::Program {
        name: "run.sh".into(),
        type_name: Some("Shell Script".into()),
    };
    assert_eq!(desktop.open_entry(id, "e/run.sh", false).unwrap(), expected);
    assert!(host.opened().is_empty());
    assert_eq!(
        desktop.open_entry(id, "e/run.sh", true).unwrap(),
        Opened::Opened
    );
    assert_eq!(host.opened().len(), 1);

    // Everything goes, except for what is not in the archive yet, and that is worth a
    // question. The window hears of it before that.
    assert!(!desktop.has_unfinished_work());
    fs::write(&other, "unsaved").unwrap();
    assert!(desktop.has_unfinished_work());
    assert_eq!(host.change(), Some((id, "e/notes.txt".to_owned())));
    // It hears of it once more if the file is opened from the archive as it is now.
    let id = open(&desktop, &archive).id;
    desktop.open_entry(id, "e/notes.txt", false).unwrap();
    assert_eq!(host.opened(), [other.as_path()]);
    assert_eq!(host.change(), Some((id, "e/notes.txt".to_owned())));
    let copies = desktop.take_out(id, &["e/run.sh".into()]).unwrap();
    assert_eq!(fs::read_to_string(&copies[0]).unwrap(), "echo");
    desktop.quit();
    assert!(other.exists() && !file.exists() && !copies[0].exists());
}

#[test]
fn a_file_that_cannot_be_taken_back_is_read_only() {
    let place = Place::new();
    let (desktop, host) = desktop(&place.app);
    let inner = TestBox::build(&[("a.txt", FILE, b"text")]);
    let outer = place.write(
        "outer.tbox",
        TestBox::build(&[("in.tbox", FILE, inner.as_slice())]),
    );
    let id = open(&desktop, &outer.join("in.tbox")).id;
    desktop.open_entry(id, "a.txt", false).unwrap();
    let [file] = host.opened().try_into().unwrap();
    assert!(fs::metadata(&file).unwrap().permissions().readonly());
    desktop.quit();
    assert!(!file.exists());
}

#[test]
fn entries_are_copied_as_files() {
    let place = Place::new();
    let (desktop, host) = desktop(&place.app);
    let files = [
        ("d/a.txt", "a"),
        ("d/e/b.txt", "b"),
        ("c.txt", "c"),
        ("d/c.txt", "other"),
    ];
    let id = open(&desktop, &place.archive("a.tbox", &files)).id;
    let copy = |entries: &[&str]| {
        done(
            &desktop,
            json!({"kind": "copy", "archive": id, "entries": entries}),
        );
        let files = host.copied.lock().unwrap().clone();
        let names = files
            .iter()
            .map(|f| f.file_name().unwrap().to_str().unwrap().to_owned());
        let mut names: Vec<_> = names.collect();
        names.sort();
        (files, names)
    };
    // As in a folder that is shown.
    let (files, names) = copy(&["d/a.txt", "d/e"]);
    assert_eq!(names, ["a.txt", "e"]);
    let folder = files.iter().find(|f| f.ends_with("e")).unwrap();
    assert_eq!(fs::read_to_string(folder.join("b.txt")).unwrap(), "b");
    // As found by a search: everything next to each other, whatever its name.
    let (files, names) = copy(&["d/c.txt", "c.txt", "d/e/b.txt"]);
    assert_eq!(names.len(), 3, "{names:?}");
    let mut contents: Vec<_> = files
        .iter()
        .map(|f| fs::read_to_string(f).unwrap())
        .collect();
    contents.sort();
    assert_eq!(contents, ["b", "c", "other"]);
}

#[test]
fn checksums_with_and_without_a_list() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let a = place.write("r/a.txt", "abc");
    place.write("r/b.txt", "changed");
    let list = place.write(
        "r/CRC32SUMS",
        "352441c2  a.txt\n352441c2  b.txt\n352441c2  missing.txt\n",
    );
    let (result, _) = run(&desktop, json!({"kind": "verify", "lists": [list]}), &[]);
    assert_eq!(result.outcome, Outcome::Incomplete);
    let lines: Vec<_> = result
        .hashes
        .iter()
        .map(|h| (h.path.clone(), h.value.is_some(), h.value == h.expected))
        .collect();
    let path = |name: &str| place.path("r").join(name).display().to_string();
    let expected = [
        (path("a.txt"), true, true),
        (path("b.txt"), true, false),
        (path("missing.txt"), false, false),
    ];
    assert_eq!(lines, expected);
    // The window finds the reason by the path.
    let problems: Vec<_> = result
        .problems
        .iter()
        .map(|p| (p.code, p.path.clone().unwrap()))
        .collect();
    let expected = [
        ("checksum_mismatch", path("b.txt")),
        ("not_found", path("missing.txt")),
    ];
    assert_eq!(problems, expected);

    let files = json!([a, place.path("r/missing.txt")]);
    let hash = json!({"kind": "hash", "files": files, "algorithms": ["crc32", "md5"]});
    let (result, _) = run(&desktop, hash, &[]);
    let values: Vec<_> = result.hashes.iter().map(|h| h.value.as_deref()).collect();
    let md5 = "900150983cd24fb0d6963f7d28e17f72";
    assert_eq!(values, [Some("352441c2"), Some(md5), None, None]);

    let id = open(
        &desktop,
        &place.archive("a.tbox", &[("x/y", "abc"), ("z", "")]),
    )
    .id;
    let hash = json!({
        "kind": "hash-entries", "archive": id, "entries": ["x"], "algorithms": ["crc32"],
    });
    let hashes = done(&desktop, hash).hashes;
    assert_eq!((hashes[0].path.as_str(), hashes.len()), ("x/y", 1));
}

#[test]
fn previews_and_pictures() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let mut picture = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_fn(900, 600, |x, y| image::Rgb([x as u8, y as u8, 99]))
        .write_to(&mut picture, image::ImageFormat::Png)
        .unwrap();
    let long = "아기사슴\n".repeat(80_000);
    let sound: Vec<u8> = (0..3000_u32).map(|i| i as u8).collect();
    let archive = place.write(
        "a.tbox",
        TestBox::build(&[
            ("d/사진 1.png", FILE, picture.get_ref()),
            ("d/old.tif", FILE, b"not really"),
            (
                "d/legacy.txt",
                FILE,
                b"\xbe\xc6\xb1\xe2\xbb\xe7\xbd\xbf \xbe\xd0\xc3\xe0",
            ),
            ("d/long.md", FILE, long.as_bytes()),
            ("d/song.mp3", FILE, &sound),
            ("d/letter.docx", FILE, b"PK"),
            ("Makefile", FILE, b"all:\n"),
        ]),
    );
    let id = open(&desktop, &archive).id;
    let preview = |entry: &str| desktop.preview(id, entry).unwrap();
    let text = |entry: &str| match preview(entry) {
        Preview::Text { text, truncated } => (text, truncated),
        other => panic!("{entry}: {other:?}"),
    };
    assert_eq!(text("Makefile"), ("all:\n".to_owned(), false));
    assert_eq!(text("d/legacy.txt").0, "아기사슴 압축");
    let (shown, truncated) = text("d/long.md");
    assert!(
        truncated && shown.len() <= 512 << 10 && shown.ends_with(['아', '기', '사', '슴', '\n'])
    );
    let none = |reason| Preview::None { reason };
    assert_eq!(preview("d"), none(NoPreview::Folder));
    assert_eq!(preview("nothing"), none(NoPreview::Folder));
    assert_eq!(preview("d/letter.docx"), none(NoPreview::UnknownType));

    let Preview::Image { url } = preview("d/사진 1.png") else {
        panic!("there is no picture");
    };
    let path = |url: &str| url.strip_prefix("babydeer://localhost").unwrap().to_owned();
    assert_eq!(
        path(&url),
        format!("/{id}/full/d/%EC%82%AC%EC%A7%84%201.png")
    );
    let full = desktop.serve(&path(&url), None);
    assert_eq!((full.status, &full.body), (200, picture.get_ref()));
    assert!(
        full.headers
            .contains(&("Content-Type", "image/png".to_owned()))
    );
    let small = desktop.media_url(id, "d/사진 1.png", Some(320));
    for _ in 0..2 {
        let small = desktop.serve(&path(&small), None);
        let decoded = image::load_from_memory(&small.body).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (320, 213));
    }

    let Preview::Audio { url } = preview("d/song.mp3") else {
        panic!("there is no sound");
    };
    let all = desktop.serve(&path(&url), None);
    assert_eq!((all.status, &all.body), (200, &sound));
    let part = desktop.serve(&path(&url), Some("bytes=1000-1999"));
    assert_eq!((part.status, &part.body[..]), (206, &sound[1000..2000]));
    assert!(
        part.headers
            .contains(&("Content-Range", "bytes 1000-1999/3000".to_owned()))
    );
    assert_eq!(desktop.serve(&path(&url), Some("bytes=3000-")).status, 416);

    for wrong in [
        "/x",
        &format!("/{id}/full/d/none.png"),
        &format!("/{id}/full/Makefile"),
    ] {
        assert_eq!(desktop.serve(wrong, None).status, 404, "{wrong}");
    }
    desktop.close(id);
    assert_eq!(desktop.serve(&path(&small), None).status, 404);
}

#[test]
fn what_a_window_opens_for() {
    let place = Place::with_all_formats();
    let (desktop, _host) = desktop(&place.app);
    let work = place.path("");
    let intent = |arguments: &[&str]| desktop.intent(arguments.iter().map(OsString::from), &work);
    let request = |intent: Intent| match intent {
        Intent::Task { request } => *request,
        other => panic!("{other:?}"),
    };
    assert_eq!(intent(&[]), Intent::Setup);
    change_settings(&desktop, |s| s.setup_done = true);
    assert_eq!(intent(&[]), Intent::Home);
    assert_eq!(intent(&["-psn_0_12345"]), Intent::Home);

    let a = place.archive("a b.tbox", &[("x", "x")]);
    let b = place.archive("b.tbox", &[("y", "y")]);
    let note = place.write("note.txt", "text");
    let sums = place.write("SHA256SUMS", format!("{}  a b.tbox\n", "0".repeat(64)));
    let open = Intent::Open { path: a.clone() };
    assert_eq!(intent(&["a b.tbox"]), open);
    let address = format!("file://{}", a.display()).replace(' ', "%20");
    if cfg!(unix) {
        assert_eq!(intent(&[&address]), open);
    }
    let archives = Intent::Archives {
        paths: vec![a.clone(), b.clone()],
    };
    assert_eq!(intent(&["a b.tbox", "b.tbox"]), archives);
    let inputs = vec![a.clone(), note.clone()];
    assert_eq!(intent(&["a b.tbox", "note.txt"]), Intent::Create { inputs });
    assert_eq!(intent(&["SHA256SUMS"]), Intent::Hash { files: vec![sums] });
    // Technically, they are archives.
    let letters = ["a.docx", "b.docx"].map(|name| place.archive(name, &[("x", "x")]));
    let path = letters[0].clone();
    assert_eq!(intent(&["a.docx"]), Intent::Open { path });
    let inputs = letters.to_vec();
    assert_eq!(intent(&["a.docx", "b.docx"]), Intent::Create { inputs });
    assert!(desktop.inspect(&letters).iter().all(|info| !info.archive));
    let path = place.path("gone.zip");
    assert_eq!(intent(&["gone.zip"]), Intent::Open { path });
    // The window compares paths, and their text has to say where they lead.
    fs::create_dir_all(work.join("sub")).unwrap();
    let real = if cfg!(windows) {
        a.clone()
    } else {
        fs::canonicalize(&a).unwrap()
    };
    let open = Intent::Open { path: real };
    assert_eq!(intent(&["sub/../a b.tbox"]), open);
    let menu = intent(&["--shell-verb", "open", "sub/../a b.tbox"]);
    assert_eq!(menu, open);
    change_settings(&desktop, |s| {
        s.extract.double_click = DoubleClick::Extract;
        s.extract.destination = Destination::Folder {
            path: place.path("Out"),
        };
    });
    let JobRequest::Extract {
        archives,
        destination,
        ..
    } = request(intent(&["a b.tbox"]))
    else {
        panic!("nothing is extracted");
    };
    assert_eq!(
        (archives, destination),
        (vec![a.clone()], Some(place.path("Out")))
    );

    // From the menu of the file manager
    let menu =
        |verb: &[&str]| intent(&[&["--shell-verb"], verb, &["a b.tbox", "note.txt"]].concat());
    for (verb, mode) in [
        ("extract-here", FolderMode::Never),
        ("extract-smart", FolderMode::Smart),
        ("extract-folder", FolderMode::Always),
    ] {
        let JobRequest::Extract {
            archives,
            destination,
            folder,
            ..
        } = request(menu(&[verb]))
        else {
            panic!("{verb} did not extract");
        };
        assert_eq!(
            (archives, destination, folder),
            (vec![a.clone()], None, mode),
            "{verb}"
        );
    }
    assert_eq!(
        menu(&["extract-to"]),
        Intent::ExtractTo {
            archives: vec![a.clone()]
        }
    );
    let books = place.path("books");
    fs::create_dir(&books).unwrap();
    change_settings(&desktop, |settings| {
        settings.extract.trash_archive = true;
        settings.extract.conflicts = ConflictPolicy::Overwrite;
        settings
            .extract_presets
            .push(babydeer_app::settings::ExtractPreset {
                name: "Books".into(),
                path: books.clone(),
                folder: FolderMode::Always,
                conflicts: ConflictPolicy::Rename,
            });
    });
    let JobRequest::Extract {
        archives,
        destination,
        folder,
        conflicts,
        trash_archive,
        ..
    } = request(menu(&["extract-preset", "Books"]))
    else {
        panic!("missing extraction target")
    };
    assert_eq!(archives, std::slice::from_ref(&a));
    assert_eq!(destination, Some(books.clone()));
    assert_eq!(folder, FolderMode::Always);
    assert_eq!(conflicts, ConflictPolicy::Rename);
    assert!(!trash_archive);
    assert_eq!(menu(&["extract-preset", "Gone"]), menu(&["extract-to"]));
    fs::remove_dir(&books).unwrap();
    assert_eq!(menu(&["extract-preset", "Books"]), menu(&["extract-to"]));
    assert_eq!(menu(&["open"]), open);
    assert_eq!(
        menu(&["convert"]),
        Intent::Convert {
            archives: vec![a.clone()]
        }
    );
    let both = vec![a.clone(), note.clone()];
    assert_eq!(
        menu(&["compress"]),
        Intent::Create {
            inputs: both.clone()
        }
    );
    assert_eq!(
        menu(&["checksums"]),
        Intent::Hash {
            files: both.clone()
        }
    );
    assert_eq!(menu(&["nonsense"]), Intent::Home);

    change_settings(&desktop, |s| {
        s.create.options.method = Some("store".into());
        s.create.destination = Destination::Folder {
            path: place.path("New"),
        };
        let mut options = options();
        options.volume_size = Some(1 << 20);
        s.presets = vec![Preset {
            name: "Mail".into(),
            options,
            in_menu: true,
        }];
    });
    let name = work.file_name().unwrap().to_str().unwrap();
    let JobRequest::Create {
        inputs,
        output,
        options,
        conflicts,
        ..
    } = request(menu(&["compress-7z"]))
    else {
        panic!("nothing is created");
    };
    assert_eq!((inputs, conflicts), (both, ConflictPolicy::Rename));
    assert_eq!(output, Some(place.path("New").join(format!("{name}.7z"))));
    assert_eq!(options.format, "7z");
    let JobRequest::Create {
        output, options, ..
    } = request(menu(&["compress-preset", "Mail"]))
    else {
        panic!("nothing is created");
    };
    assert_eq!(output, Some(place.path("New").join(format!("{name}.tbox"))));
    assert_eq!(options.format, "testbox");
    let JobRequest::Create { output, each, .. } = request(menu(&["compress-each"])) else {
        panic!("nothing is created");
    };
    assert_eq!((output, each), (Some(place.path("New")), true));
    assert!(matches!(
        menu(&["compress-preset", "Gone"]),
        Intent::Create { .. }
    ));
}

#[test]
fn two_windows_do_not_undo_each_other() {
    let place = Place::new();
    let (first, _host) = desktop(&place.app);
    let second = first.new_window(Arc::new(TestHost::default()));
    let start = |desktop: &Desktop| desktop.startup(Default::default(), Intent::Home).settings;
    let (mut one, mut two) = (start(&first), start(&second));
    one.threads = 3;
    first.save_settings(&one).unwrap();
    two.extract.open_folder = true;
    second.save_settings(&two).unwrap();
    two.extract.open_folder = false;
    second.save_settings(&two).unwrap();
    let saved = place.app.settings().0;
    assert_eq!((saved.threads, saved.extract.open_folder), (3, false));

    let archive = place.archive("a.tbox", &[("1", "one")]);
    let (mine, theirs) = (open(&first, &archive).id, open(&second, &archive).id);
    assert_ne!(mine, theirs);
    second.close_window();
    assert!(first.list(theirs, "").is_err());
    assert_eq!(names(&first, mine, ""), ["1"]);
}

#[test]
fn closing_a_window_stops_its_jobs() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let locked = place.locked("a.tbox", "secret", &[("x", "content")]);
    let (sender, events) = mpsc::channel();
    let request: JobRequest = from_window(extract(&[&locked], Some(&place.path("out"))));
    let job = desktop.start(request, move |event| sender.send(event).unwrap());
    // It waits for an answer that never comes.
    let question = events
        .iter()
        .find(|event| matches!(event, JobEvent::Question { .. }));
    assert!(question.is_some() && desktop.is_busy());
    let before = Instant::now();
    desktop.close_window();
    assert!(!desktop.is_busy() && before.elapsed() < Duration::from_secs(5));
    let Some(JobEvent::Finished { result }) = events.iter().last() else {
        panic!("the job has no end");
    };
    assert_eq!((result.outcome, result.error), (Outcome::Cancelled, None));
    // Whoever is late does no harm.
    let job = job.unwrap();
    desktop.pause(job);
    desktop.cancel(job);
}

#[test]
fn several_archives_go_to_a_common_folder() {
    let place = Place::new();
    let (desktop, host) = desktop(&place.app);
    let a = place.archive("a.tbox", &[("1", "one"), ("2", "two")]);
    let b = place.archive("b.tbox", &[("only.txt", "three")]);
    let mut request = extract(&[&a, &b], None);
    request["openFolder"] = json!(true);
    let result = done(&desktop, request);
    assert_eq!(result.destination, Some(place.path("")));
    assert_eq!(result.outputs, [place.path("a"), place.path("only.txt")]);
    assert_eq!(
        result.written,
        [place.path("a/1"), place.path("a/2"), place.path("only.txt")]
    );
    assert_eq!(host.opened(), [place.path("")]);

    // A folder of its own is opened, a single file is shown among the others.
    let mut request = extract(&[&a], Some(&place.path("out")));
    request["openFolder"] = json!(true);
    let result = done(&desktop, request);
    assert_eq!(result.destination, Some(place.path("out/a")));
    assert_eq!(host.opened(), [place.path("out/a")]);
    let mut request = extract(&[&b], Some(&place.path("out")));
    request["openFolder"] = json!(true);
    done(&desktop, request);
    assert_eq!(*host.revealed.lock().unwrap(), [place.path("out/only.txt")]);
    change_settings(&desktop, |settings| settings.remember = false);
    let forgotten = done(&desktop, extract(&[&b], Some(&place.path("private"))));
    assert!(forgotten.written.is_empty());
    assert!(forgotten.fully_extracted);
    let mut skip = extract(&[&b], Some(&place.path("private")));
    skip["conflicts"] = json!("skip");
    let skipped = done(&desktop, skip);
    assert!(!skipped.fully_extracted);
    assert_eq!(forgotten.files, 1);
}

#[test]
fn testing_converting_and_repairing() {
    let place = Place::with_all_formats();
    let (desktop, _host) = desktop(&place.app);
    let good = place.archive("good.tbox", &[("a.txt", "a"), ("b.txt", "b")]);
    let bad = place.write("bad.tbox", "nonsense");
    let test = json!({"kind": "test", "archives": [good, bad], "password": null});
    let (result, _) = run(&desktop, test, &[]);
    assert_eq!((result.outcome, result.files), (Outcome::Incomplete, 2));
    let problem = &result.problems[0];
    let bad = bad.display().to_string();
    assert_eq!(
        (problem.code, &problem.path),
        ("unknown_format", &Some(bad))
    );
    assert!(result.outputs.is_empty());

    let locked = place.locked("locked.tbox", "secret", &[("x", "content")]);
    let convert = |new_password: Value| {
        let mut options = json!(options());
        options["format"] = json!("zip");
        let request = json!({
            "kind": "convert", "archives": [locked], "destination": place.path("new"),
            "options": options, "password": "secret", "newPassword": new_password,
            "conflicts": "rename",
        });
        let result = done(&desktop, request);
        let [output] = result.outputs.try_into().unwrap();
        let size = fs::metadata(&output).unwrap().len();
        assert_eq!(result.output_size, Some(size));
        output
    };
    let kept = convert(json!({"kind": "keep"}));
    assert_eq!(kept, place.path("new/locked.zip"));
    assert!(open(&desktop, &kept).details.encrypted);
    let open_to_all = convert(json!({"kind": "none"}));
    assert_eq!(open_to_all, place.path("new/locked (2).zip"));
    assert!(!open(&desktop, &open_to_all).details.encrypted);
    let other = convert(json!({"kind": "set", "password": "other"}));
    let e = try_open(&place_desktop(&place), &other, Some("secret")).unwrap_err();
    assert_eq!(e.code(), ErrorCode::WrongPassword);

    // The list at the end is missing.
    let content = fs::read(&open_to_all).unwrap();
    let cut = place.write("cut.zip", &content[..content.len() - 60]);
    let result = done(&desktop, json!({"kind": "repair", "archive": cut}));
    assert_eq!(result.files, 1);
    let [repaired] = result.outputs.try_into().unwrap();
    assert_eq!(names(&desktop, open(&desktop, &repaired).id, ""), ["x"]);

    let inputs = [
        place.write("each/one.txt", "1"),
        place.write("each/two.txt", "2"),
    ];
    let mut request = create(
        &[&inputs[0], &inputs[1]],
        &place.path("unused"),
        "zip",
        None,
    );
    request["output"] = Value::Null;
    request["each"] = json!(true);
    let result = done(&desktop, request);
    assert_eq!(
        result.outputs,
        [place.path("each/one.zip"), place.path("each/two.zip")]
    );
}

#[test]
fn chosen_saved_password_is_applied_by_the_desktop() {
    let place = Place::with_all_formats();
    let (desktop, _) = desktop(&place.app);
    change_settings(&desktop, |s| s.use_saved_passwords = false);
    let input = place.write("record.txt", "data");
    let output = place.path("protected.7z");
    let mut request = create(&[&input], &output, "7z", None);
    request["options"]["encryptNames"] = json!(Settings::default().create.options.encrypt_names);
    request["savedPassword"] = json!("Work");

    // A stale selection must never produce a plain archive.
    let (result, _) = run(&desktop, request.clone(), &[]);
    assert_eq!(result.outcome, Outcome::Failed);
    assert!(!output.exists());
    desktop.add_password("Work", "office password").unwrap();
    let mut ambiguous = request.clone();
    ambiguous["password"] = json!("typed");
    assert_eq!(run(&desktop, ambiguous, &[]).0.outcome, Outcome::Failed);
    assert!(!output.exists());

    done(&desktop, request);
    let stranger = place_desktop(&place);
    assert_eq!(
        try_open(&stranger, &output, None).unwrap_err().code(),
        ErrorCode::PasswordRequired
    );
    let opened = try_open(&stranger, &output, Some("office password")).unwrap();
    assert!(opened.details.names_encrypted);
    assert_eq!(names(&stranger, opened.id, ""), ["record.txt"]);
}

#[test]
fn templates_name_suggestions_shell_and_individual_archives() {
    let place = Place::with_all_formats();
    let (desktop, _) = desktop(&place.app);
    let path = place.write("한글%Y.txt", "test");
    let mut settings = desktop.app().settings().0;
    settings
        .set("create.nameTemplate", "backup-{name}-%Y%m%d")
        .unwrap();
    settings.set("create.dateSuffix", "custom").unwrap();
    desktop.save_settings(&settings).unwrap();
    let suggested = desktop
        .suggest_output(std::slice::from_ref(&path), "tar.gz")
        .unwrap();
    let name = suggested.file_name().unwrap().to_str().unwrap();
    let date = name
        .strip_prefix("backup-한글%Y-")
        .unwrap()
        .strip_suffix(".tar.gz")
        .unwrap();
    assert_eq!(date.len(), 8);
    assert!(date.bytes().all(|b| b.is_ascii_digit()));

    settings
        .set("create.nameTemplate", "backup-{name}")
        .unwrap();
    desktop.save_settings(&settings).unwrap();
    let intent = desktop.intent(
        [
            OsString::from("--shell-verb"),
            "compress-zip".into(),
            path.clone().into(),
        ],
        &place.path(""),
    );
    let Intent::Task { request } = intent else {
        panic!("expected a shell task")
    };
    let JobRequest::Create { output, .. } = *request else {
        panic!("expected a creation")
    };
    assert_eq!(output.unwrap(), place.path("backup-한글%Y.zip"));
    let mut request = create(&[&path], &place.path("each"), "zip", None);
    request["each"] = json!(true);
    assert_eq!(
        done(&desktop, request).outputs,
        [place.path("each/backup-한글%Y.zip")]
    );
    for bad in [
        "%Y",
        "../{name}",
        "C:\\path-{name}",
        "{name}%n",
        "{name}{name}",
        "{name}%",
    ] {
        assert!(settings.set("create.nameTemplate", bad).is_err(), "{bad}");
    }
}

#[test]
fn desktop_limits_and_date_suffix_follow_the_settings() {
    use babydeer_app::settings::DateSuffix;
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let path = place.archive("photos.tbox", &[("1.txt", "one"), ("2.txt", "two")]);
    change_settings(&desktop, |s| {
        s.extract.max_files = 1;
        s.create.date_suffix = DateSuffix::DateTime;
    });
    let dated = desktop
        .suggest_output(std::slice::from_ref(&path), "testbox")
        .unwrap();
    let name = dated.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("photos_") && name.ends_with(".tbox"),
        "{name}"
    );
    assert_eq!(name.len(), "photos_2026-01-02_03-04-05.tbox".len());
    let (result, _) = run(&desktop, extract(&[&path], None), &[]);
    assert_eq!(result.outcome, Outcome::Failed);
    assert!(!place.path("photos/1.txt").exists());
    change_settings(&desktop, |s| {
        s.extract.max_files = 0;
        s.extract.max_mib = 1;
    });
    let large = place.archive("large.tbox", &[("large.bin", &"a".repeat(1_048_577))]);
    let (result, _) = run(&desktop, extract(&[&large], None), &[]);
    assert_eq!(result.outcome, Outcome::Failed);
    assert!(!place.path("large.bin").exists());
    done(&desktop, extract(&[&path], None));
}

#[test]
fn file_promises_wait_for_a_drop_and_never_replace_a_target() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let path = place.archive("records.tbox", &[("dir/a.txt", "one"), ("a.txt", "two")]);
    let id = open(&desktop, &path).id;
    assert!(
        desktop
            .promised_files(id, &["dir".into()], false)
            .unwrap()
            .is_empty()
    );
    assert!(
        desktop
            .promised_files(id, &["dir/a.txt".into(), "a.txt".into()], true)
            .unwrap()
            .is_empty()
    );
    let files = desktop
        .promised_files(id, &["dir/a.txt".into()], true)
        .unwrap();
    let file = files.first().unwrap();
    let target = place.path("a (2).txt");
    assert!(!target.exists());
    assert_eq!(desktop.promised_bytes(id, file).unwrap(), b"one");
    desktop.deliver_file(id, file, &target).unwrap();
    assert_eq!(place.read("a (2).txt"), "one");
    place.write("a (2).txt", "kept");
    assert!(desktop.deliver_file(id, file, &target).is_err());
    assert_eq!(place.read("a (2).txt"), "kept");
    desktop.close(id);
    assert!(desktop.promised_bytes(id, file).is_err());
}

#[test]
fn ordinary_programs_extract_without_questions_but_still_need_consent_to_open() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let one = place.archive(
        "tools.tbox",
        &[("setup.exe", "program"), ("tools.dll", "library")],
    );
    let two = place.archive(
        "scripts.tbox",
        &[("run.cmd", "script"), ("build.py", "source")],
    );
    let mut request = extract(&[&one, &two], Some(&place.path("out")));
    request["folder"] = json!("never");
    assert_eq!(done(&desktop, request).files, 4);
    assert_eq!(place.read("out/setup.exe"), "program");
    assert_eq!(place.read("out/build.py"), "source");
    let id = open(&desktop, &one).id;
    assert!(matches!(
        desktop.open_entry(id, "setup.exe", false).unwrap(),
        Opened::Program { .. }
    ));
}

#[test]
fn review_selected_files_before_extracting_anything() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let archive = place.archive(
        "mail.tbox",
        &[
            ("readme.txt", "welcome"),
            ("notes/run.ps1", "script"),
            ("other.lnk", "shortcut"),
            ("report.pdf.EXE", "program"),
            ("a\u{202e}b.txt", "hidden"),
        ],
    );
    let out = place.path("out");
    let mut request = extract(&[&archive], Some(&out));
    request["trashArchive"] = json!(true);
    request["folder"] = json!("never");
    let (cancelled, events) = run(&desktop, request.clone(), &[json!({"kind":"cancel"})]);
    assert_eq!(cancelled.outcome, Outcome::Cancelled);
    assert!(!out.exists());
    let question = events
        .iter()
        .find_map(|event| match event {
            JobEvent::Question { question, .. } => Some(json!(question)),
            _ => None,
        })
        .unwrap();
    assert_eq!(question["kind"], "review");
    assert_eq!(question["archive"], "mail.tbox");
    assert_eq!(question["count"], 2);
    assert_eq!(
        question["entries"],
        json!(["report.pdf.EXE", r"a\u{202e}b.txt"])
    );
    assert_eq!(question["other"], true);

    let (filtered, _) = run(
        &desktop,
        request.clone(),
        &[json!({"kind":"review","action":"omit"})],
    );
    assert_eq!(filtered.outcome, Outcome::Done);
    assert_eq!(filtered.files, 3);
    assert!(!filtered.fully_extracted);
    assert_eq!(place.read("out/notes/run.ps1"), "script");
    assert_eq!(place.read("out/other.lnk"), "shortcut");
    assert!(!out.join("report.pdf.EXE").exists());
    assert!(!out.join("a\u{202e}b.txt").exists());
    assert_eq!(place.read("out/readme.txt"), "welcome");
    assert!(archive.exists());

    request["entries"] = json!(["readme.txt"]);
    assert_eq!(done(&desktop, request.clone()).files, 1);
    request["entries"] = json!(["notes"]);
    assert_eq!(done(&desktop, request.clone()).files, 1);
    request["entries"] = json!(["report.pdf.EXE"]);
    let (confirmed, _) = run(
        &desktop,
        request,
        &[json!({"kind":"review","action":"extract"})],
    );
    assert_eq!(confirmed.outcome, Outcome::Done);
    assert_eq!(place.read("out/report.pdf.EXE"), "program");
}

#[test]
fn a_review_answer_never_carries_over_to_the_next_archive() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let one = place.archive("one.tbox", &[("first.jpg.cmd", "script")]);
    let two = place.archive("two.tbox", &[("other.txt.EXE", "program")]);
    let three = place.archive("three.tbox", &[("readme.txt", "safe")]);
    let out = place.path("out");
    let (result, _) = run(
        &desktop,
        extract(&[&one, &two, &three], Some(&out)),
        &[
            json!({"kind":"review","action":"extract"}),
            json!({"kind":"cancel"}),
        ],
    );
    assert_eq!(result.outcome, Outcome::Cancelled);
    assert_eq!(place.read("out/first.jpg.cmd"), "script");
    assert!(!out.join("other.txt.EXE").exists());
    assert!(!out.join("readme.txt").exists());
}

#[test]
fn scans_count_skips_and_stop_on_detection() {
    let place = Place::new();
    let (desktop, _host) = desktop(&place.app);
    let path = place.archive(
        "scan.tbox",
        &[("empty", ""), ("inner/a", "one"), ("b", "two")],
    );
    let id = open(&desktop, &path).id;
    let mut seen = vec![];
    let report = desktop
        .scan_members(id, |name, data| {
            seen.push(data.to_vec());
            Some(name == "inner/a")
        })
        .unwrap();
    assert_eq!(seen, [b"one"]);
    assert_eq!(report.detection.as_deref(), Some("inner/a"));
    assert_eq!((report.checked, report.skipped), (1, 2));
    let missing = desktop.scan_members(id, |_, _| None).unwrap();
    assert_eq!((missing.checked, missing.skipped), (0, 3));
    desktop.close(id);
    assert!(desktop.scan_members(id, |_, _| Some(false)).is_err());
}

#[test]
fn large_file_drag_streams_past_the_in_memory_limit() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let place = Place::with_all_formats();
    let (desktop, _) = desktop(&place.app);
    let data = "large".repeat(3_500_000);
    let source = place.write("a.txt", &data);
    let path = place.path("large.zip");
    let mut request = create(&[&source], &path, "zip", None);
    request["options"]["method"] = json!("store");
    done(&desktop, request);
    let id = open(&desktop, &path).id;
    let files = desktop.promised_files(id, &["a.txt".into()], true).unwrap();
    let file = files.first().unwrap();
    assert!(desktop.promised_bytes(id, file).is_err());
    let mut stream = desktop.promised_stream(id, file).unwrap();
    let mut output = String::new();
    stream.read_to_string(&mut output).unwrap();
    assert!(data == output);
    let mut changed = file.clone();
    changed.size = Some(1);
    assert!(desktop.promised_stream(id, &changed).is_err());
    desktop.close(id);
    assert!(desktop.promised_stream(id, file).is_err());

    // A bad checksum must fail the transfer before the advertised length.
    let mut zip = fs::OpenOptions::new().write(true).open(&path).unwrap();
    zip.seek(SeekFrom::Start(1 << 20)).unwrap();
    zip.write_all(b"!").unwrap();
    drop(zip);
    let id = open(&desktop, &path).id;
    let files = desktop.promised_files(id, &["a.txt".into()], true).unwrap();
    let mut stream = desktop.promised_stream(id, files.first().unwrap()).unwrap();
    let mut bytes = Vec::new();
    assert!(stream.read_to_end(&mut bytes).is_err());
    assert!(bytes.len() < data.len());
}
