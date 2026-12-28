//! What depends on the abilities of the real formats.

mod common;

use std::{fs, path::Path};

use babydeer_app::{
    App,
    jobs::{
        Access, Change, Control, ConvertRequest, CreateRequest, Created, EditRequest, Recompress,
        Report,
    },
    options::{CreateOptions, SelfExtractor},
};
use babydeer_core::{Ctx, ErrorCode, Password, format::OpenOptions};
use common::Place;

fn options(format: &str) -> CreateOptions {
    CreateOptions {
        format: format.into(),
        ..CreateOptions::default()
    }
}

fn request(place: &Place, name: &str, options: CreateOptions) -> CreateRequest {
    CreateRequest {
        inputs: vec![place.path("notes")],
        output: Some(place.path(name)),
        options,
        ..CreateRequest::default()
    }
}

/// Paths and methods of the files in an archive.
fn methods(app: &App, archive: &Path) -> Vec<(String, String)> {
    let options = OpenOptions::default();
    let archive = app.engine().open(archive, &options, &Ctx::default());
    let archive = archive.unwrap();
    let files = archive.entries().iter().filter(|entry| !entry.is_dir());
    let files = files.map(|e| (e.path.clone(), e.method.clone().unwrap_or_default()));
    files.collect()
}

#[test]
fn new_files_in_a_locked_zip_get_the_cipher_of_the_others() {
    let place = Place::with_all_formats();
    place.write("notes/a.txt", "first ".repeat(100));
    place.write("notes/b.txt", "second ".repeat(100));
    let new = place.write("new.txt", "third ".repeat(100));
    let add = |archive: &Path, cipher: Option<&str>| {
        let request = EditRequest {
            archive: archive.to_path_buf(),
            access: Access {
                passwords: vec![Password::new("secret")],
                ..Access::default()
            },
            changes: vec![Change::Add {
                files: vec![new.clone()],
                folder: String::new(),
                collect: Default::default(),
                update: false,
            }],
            options: CreateOptions {
                cipher: cipher.map(str::to_owned),
                ..CreateOptions::default()
            },
            ..EditRequest::default()
        };
        let report = place.app.edit(&request, &Control::silent());
        assert!(report.error().is_none(), "{:?}", report.error());
        let codes: Vec<_> = report.warnings().map(|warning| warning.code).collect();
        let methods = methods(&place.app, archive);
        let new = methods.into_iter().find(|(path, _)| path == "new.txt");
        (new.unwrap().1, codes)
    };
    let archive = |cipher: &str| {
        let request = CreateRequest {
            password: Some(Password::new("secret")),
            options: CreateOptions {
                cipher: Some(cipher.into()),
                ..options("zip")
            },
            ..request(&place, &format!("{cipher}.zip"), options("zip"))
        };
        let report = place.app.create(&request, &Control::silent());
        assert!(report.error().is_none(), "{:?}", report.error());
        place.path(&format!("{cipher}.zip"))
    };
    let old = archive("zipcrypto");
    let (method, warnings) = add(&old, None);
    assert!(method.contains("ZipCrypto"), "{method}");
    assert_eq!(warnings, ["weak_encryption"]);
    let (method, warnings) = add(&archive("aes192"), None);
    assert!(method.contains("AES-192"), "{method}");
    assert!(warnings.is_empty());
    // Asked for something else, it does that.
    let (method, warnings) = add(&old, Some("aes256"));
    assert!(method.contains("AES-256"), "{method}");
    assert!(warnings.is_empty());
}

#[test]
fn combinations_that_do_not_exist_are_refused_at_once() {
    let place = Place::with_all_formats();
    place.write("notes/a.txt", "text");
    let code = |request: &CreateRequest| {
        let report = place.app.create(request, &Control::silent());
        let error = report.error().expect("this cannot work");
        let output = request.output.as_ref().unwrap();
        assert!(!output.exists());
        assert!(!error.message().contains(".tmp"), "{error}");
        error.code()
    };
    let solid = |options: CreateOptions| CreateOptions {
        solid: Some(true),
        ..options
    };
    let locked = CreateRequest {
        password: Some(Password::new("secret")),
        ..request(&place, "a.egg", solid(options("egg")))
    };
    assert_eq!(code(&locked), ErrorCode::UnsupportedOperation);
    let split = CreateOptions {
        volume_size: Some(1 << 20),
        ..solid(options("egg"))
    };
    let split = request(&place, "a.egg", split);
    assert_eq!(code(&split), ErrorCode::UnsupportedOperation);
    // Both work without the other.
    for request in [
        CreateRequest {
            options: options("egg"),
            ..locked
        },
        request(&place, "solid.egg", solid(options("egg"))),
    ] {
        let report = place.app.create(&request, &Control::silent());
        assert!(report.error().is_none(), "{:?}", report.error());
    }
    let tiny = CreateOptions {
        volume_size: Some(1000),
        ..options("alz")
    };
    let tiny = request(&place, "a.alz", tiny);
    assert_eq!(code(&tiny), ErrorCode::InvalidArgument);
}

#[test]
fn a_conversion_says_what_gets_lost() {
    let place = Place::with_all_formats();
    place.write("notes/a.txt", "text");
    let secret = || Password::new("secret");
    let hidden = CreateRequest {
        password: Some(secret()),
        options: CreateOptions {
            encrypt_names: true,
            ..options("7z")
        },
        ..request(&place, "hidden.7z", options("7z"))
    };
    let described = CreateRequest {
        comment: Some("for you".into()),
        ..request(&place, "described.zip", options("zip"))
    };
    for request in [hidden, described] {
        let report = place.app.create(&request, &Control::silent());
        assert!(report.error().is_none(), "{:?}", report.error());
    }
    let convert = |archive: &str, format: &str| {
        let request = ConvertRequest {
            archives: vec![place.path(archive)],
            access: Access {
                passwords: vec![secret()],
                ..Access::default()
            },
            options: options(format),
            ..ConvertRequest::default()
        };
        let report = place.app.convert(&request, &Control::silent());
        assert!(report.error().is_none(), "{:?}", report.error());
        let codes = report.warnings().map(|warning| warning.code);
        codes.collect::<Vec<_>>()
    };
    assert_eq!(convert("described.zip", "7z"), ["comment_dropped"]);
    assert_eq!(convert("hidden.7z", "zip"), ["names_not_encrypted"]);
    let [(path, method)] = &methods(&place.app, &place.path("hidden.zip"))[..] else {
        panic!("there is one file");
    };
    assert_eq!(path, "notes/a.txt");
    assert!(method.contains("AES-256"), "{method}");
}

/// Without the program there is a clear answer; the rest needs a build that has it, see
/// `docs/SFX.md`.
#[test]
fn archives_become_programs() {
    let place = Place::with_all_formats();
    place.write("notes/a.txt", "one ".repeat(100));
    let create = |name: &str, format: &str, run: Option<&str>| {
        let request = CreateRequest {
            self_extracting: Some(SelfExtractor {
                title: "Notes".into(),
                run: run.map(str::to_owned),
                ..SelfExtractor::default()
            }),
            ..request(&place, name, options(format))
        };
        place.app.create(&request, &Control::silent())
    };
    let code = |report: &Report<Created>| report.error().map(|e| e.code());
    if !babydeer_sfx::is_available() {
        let report = create("a.exe", "zip", None);
        assert_eq!(code(&report), Some(ErrorCode::UnsupportedOperation));
        assert!(!place.path("a.exe").exists());
        return;
    }
    let is_program = |name: &str| fs::read(place.path(name)).unwrap().starts_with(b"MZ");
    for format in ["zip", "7z"] {
        let name = format!("{format}.exe");
        let report = create(&name, format, None);
        assert!(report.error().is_none(), "{:?}", report.error());
        assert!(is_program(&name));
        assert_eq!(methods(&place.app, &place.path(&name)).len(), 1);
    }
    let report = create("b.exe", "tar", None);
    assert_eq!(code(&report), Some(ErrorCode::UnsupportedOperation));
    let report = create("b.exe", "zip", Some("notes\\setup.exe"));
    assert_eq!(code(&report), Some(ErrorCode::InvalidArgument));
    assert!(!place.path("b.exe").exists());

    // The compressed data of an old archive is taken over, unless the program would not
    // know what to do with it.
    let convert = |archive: &str, method: Option<&str>, format: &str| {
        let old = CreateOptions {
            method: method.map(str::to_owned),
            ..options(format)
        };
        let report = place
            .app
            .create(&request(&place, archive, old), &Control::silent());
        assert!(report.error().is_none(), "{:?}", report.error());
        let request = ConvertRequest {
            archives: vec![place.path(archive)],
            self_extracting: Some(SelfExtractor::default()),
            recompress: Recompress::Never,
            options: options(""),
            ..ConvertRequest::default()
        };
        let report = place.app.convert(&request, &Control::silent());
        assert!(report.error().is_none(), "{:?}", report.error());
        let program = Path::new(archive).with_extension("exe");
        assert!(is_program(program.to_str().unwrap()));
        methods(&place.app, &place.path(program.to_str().unwrap()))
            .remove(0)
            .1
    };
    assert_eq!(convert("old.zip", Some("store"), "zip"), "Store");
    assert!(convert("ppmd.7z", Some("ppmd"), "7z").contains("PPMd"));
    assert!(convert("rare.zipx", Some("zstd"), "zipx").contains("LZMA2"));
    assert!(convert("plain.tar", None, "tar").contains("LZMA2"));

    // In parts, the first one is the program.
    let content = babydeer_core::testing::Rng(1).bytes(300_000);
    fs::write(place.path("notes/noise"), &content).unwrap();
    let parts = CreateRequest {
        self_extracting: Some(SelfExtractor::default()),
        ..request(
            &place,
            "parts.exe",
            CreateOptions {
                volume_size: Some(64 << 10),
                ..options("zip")
            },
        )
    };
    let size = fs::metadata(place.path("zip.exe")).unwrap().len();
    let report = place.app.create(&parts, &Control::silent());
    assert_eq!(code(&report), Some(ErrorCode::InvalidArgument));
    let options = CreateOptions {
        volume_size: Some(size + (100 << 10)),
        test: true,
        ..parts.options.clone()
    };
    let report = place
        .app
        .create(&CreateRequest { options, ..parts }, &Control::silent());
    assert!(report.error().is_none(), "{:?}", report.error());
    let outputs = &report.items[0].result.as_ref().unwrap().outputs;
    assert_eq!(
        outputs[..],
        [place.path("parts.exe"), place.path("parts.exe.002")]
    );
    assert_eq!(methods(&place.app, &outputs[0]).len(), 2);
}
