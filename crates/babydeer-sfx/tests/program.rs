//! Self-extracting archives that are made and then started. The program is for Windows; on
//! Linux it works as well, but without its window. On macOS nothing can be put behind a
//! program, because it would lose its signature.

#![cfg(not(target_os = "macos"))]

use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::Duration,
};

use babydeer_core::{
    Ctx, Engine, Password, collect::CollectOptions, format::OpenOptions, ops::CreateRequest,
    writer::CreateOptions,
};
use babydeer_sfx::{Config, with_program};
use tempfile::TempDir;

/// A folder with a self-extracting archive in it.
struct Trial {
    folder: TempDir,
    program: PathBuf,
}

const FILES: [(&str, &str); 3] = [
    ("read me.txt", "Hello"),
    ("사진/여름 바다.txt", "파도"),
    ("empty.txt", ""),
];

fn engine() -> Engine {
    let mut handlers = babydeer_zip::handlers();
    handlers.extend(babydeer_7z::handlers());
    handlers.extend(babydeer_egg::handlers());
    handlers.extend(babydeer_alz::handlers());
    Engine::new(handlers)
}

impl Trial {
    fn new(format: &str, config: &Config, options: CreateOptions) -> Trial {
        let folder = tempfile::tempdir().unwrap();
        let input = folder.path().join("input");
        for (name, content) in FILES {
            write(&input.join(name), content);
        }
        // Where it works, its beginning says how to start it, whatever its name is.
        let script = "#!/bin/sh\npwd > \"$TRIAL_RESULT\"\n";
        write(&input.join("app/setup.exe"), script);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(input.join("app/setup.exe"), mode).unwrap();
        }
        if options.volume_size.is_some() {
            fs::write(input.join("bulk"), vec![0x55; 192 * 1024]).unwrap();
        }
        let itself = fs::read(env!("CARGO_BIN_EXE_babydeer-sfx")).unwrap();
        let program = folder.path().join("휴가 photos.exe");
        let request = CreateRequest {
            output: program.clone(),
            format: Some(format.into()),
            inputs: vec![input.clone()],
            collect: CollectOptions {
                base: Some(input),
                ..CollectOptions::default()
            },
            options: CreateOptions {
                stub: Some(with_program(&itself, config).unwrap()),
                ..options
            },
            overwrite: false,
        };
        let report = engine().create_from_files(&request, &ctx()).unwrap();
        if request.options.volume_size.is_some() {
            assert!(report.summary.files.len() > 1, "{format}");
        }
        let program = report.summary.files.first().unwrap().clone();
        Trial { folder, program }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn run(&self, arguments: &[&str]) -> Output {
        let temp = self.path("temp");
        fs::create_dir_all(&temp).unwrap();
        let mut command = Command::new(&self.program);
        command
            .args(arguments)
            .current_dir(self.folder.path())
            .env("TRIAL_RESULT", self.path("result"))
            .env("LANG", "en")
            .env("TMPDIR", &temp)
            .env("TMP", &temp)
            .env("TEMP", &temp);
        loop {
            match command.output() {
                // Another test has started a program while this one was being written, and
                // that has not closed the file yet.
                Err(e) if e.kind() == ErrorKind::ExecutableFileBusy => {
                    thread::sleep(Duration::from_millis(5));
                }
                result => return result.unwrap(),
            }
        }
    }

    /// Run it and compare its exit code.
    fn expect(&self, code: i32, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(code), "{arguments:?}: {text}");
        text
    }
}

fn ctx() -> Ctx {
    Ctx::builder().build()
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn check(folder: &Path) {
    for (name, content) in FILES {
        let found = fs::read_to_string(folder.join(name)).unwrap();
        assert_eq!(found, content, "{name}");
    }
}

fn with_password(password: &str) -> CreateOptions {
    CreateOptions {
        password: Some(Password::new(password)),
        ..CreateOptions::default()
    }
}

#[test]
fn everything_comes_out() {
    for format in babydeer_sfx::FORMATS {
        let trial = Trial::new(format, &Config::default(), CreateOptions::default());
        // Several files get a folder with the name of the program.
        trial.expect(0, &["/S"]);
        check(&trial.path("휴가 photos"));
        trial.expect(0, &["/auto", "/D=a/새 폴더"]);
        check(&trial.path("a/새 폴더"));

        let archive = engine()
            .open(&trial.program, &OpenOptions::default(), &ctx())
            .unwrap();
        assert_eq!(archive.format().id, format, "for other programs");
    }
}

#[test]
fn split_programs_find_the_other_volumes() {
    let stub = fs::metadata(env!("CARGO_BIN_EXE_babydeer-sfx"))
        .unwrap()
        .len();
    for format in babydeer_sfx::FORMATS {
        let trial = Trial::new(
            format,
            &Config::default(),
            CreateOptions {
                method: Some("store".into()),
                volume_size: Some(stub + 96 * 1024),
                ..CreateOptions::default()
            },
        );
        trial.expect(0, &["/S", "/D=out"]);
        check(&trial.path("out"));
        assert_eq!(
            fs::read(trial.path("out/bulk")).unwrap(),
            vec![0x55; 192 * 1024]
        );
    }
}

#[test]
fn passwords_are_needed() {
    let hidden = CreateOptions {
        encrypt_names: true,
        ..with_password("비밀 1")
    };
    for (format, options) in [
        ("zip", with_password("비밀 1")),
        ("7z", hidden),
        ("egg", with_password("비밀 1")),
        ("alz", with_password("비밀 1")),
    ] {
        let trial = Trial::new(format, &Config::default(), options);
        let text = trial.expect(1, &["/S", "/D=out"]);
        assert!(text.contains("password is needed"), "{text}");
        let text = trial.expect(1, &["/S", "/D=out", "/P=wrong"]);
        assert!(text.contains("password is wrong"), "{text}");
        assert!(!trial.path("out/read me.txt").exists());
        trial.expect(0, &["/S", "/P=비밀 1"]);
        check(&trial.path("휴가 photos"));
    }
}

#[test]
fn existing_files_are_only_replaced_on_demand() {
    let trial = Trial::new("zip", &Config::default(), CreateOptions::default());
    let old = trial.path("out/read me.txt");
    write(&old, "old");
    trial.expect(0, &["/S", "/D=out"]);
    assert_eq!(fs::read_to_string(&old).unwrap(), "old");
    assert_eq!(fs::read_dir(trial.path("out")).unwrap().count(), 5);
    trial.expect(0, &["/S", "/D=out", "/Y"]);
    check(&trial.path("out"));
}

#[test]
fn damage_and_wrong_options_are_errors() {
    let trial = Trial::new("7z", &Config::default(), CreateOptions::default());
    let text = trial.expect(1, &["/S", "/X"]);
    assert!(text.contains("/X"), "{text}");
    // Without /S it would be a window on Windows, and nobody is there to close it.
    assert!(trial.expect(0, &["/S", "/?"]).contains("/D="));

    let content = fs::read(&trial.program).unwrap();
    let itself = fs::metadata(env!("CARGO_BIN_EXE_babydeer-sfx"))
        .unwrap()
        .len();
    let settings = itself as usize;
    for len in [settings, settings + 10, settings + 60, content.len() - 1] {
        fs::write(&trial.program, &content[..len]).unwrap();
        trial.expect(1, &["/S", "/D=out"]);
    }
    let mut damaged = content;
    damaged[settings + 30] ^= 1;
    fs::write(&trial.program, damaged).unwrap();
    trial.expect(1, &["/S", "/D=out"]);
    assert!(!trial.path("out").exists());
}

#[cfg(unix)]
#[test]
fn a_program_is_started_afterwards() {
    let config = |folder: &str| Config {
        folder: folder.into(),
        run: Some("app/setup.exe".into()),
        ..Config::default()
    };
    let read = |path: PathBuf| {
        // Nobody waits for the program.
        for _ in 0..100 {
            if let Ok(text) = fs::read_to_string(&path)
                && text.ends_with('\n')
            {
                return text.trim().to_owned();
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("it was not started");
    };
    let trial = Trial::new("zip", &config("new"), CreateOptions::default());
    trial.expect(0, &["/S", "/NORUN"]);
    assert!(!trial.path("result").exists());

    // Whatever is there already is somebody else's.
    let text = trial.expect(1, &["/S"]);
    assert!(text.contains("could not be started"), "{text}");
    trial.expect(0, &["/S", "/Y"]);
    let real = fs::canonicalize(trial.path("new")).unwrap();
    assert_eq!(Path::new(&read(trial.path("result"))), real);

    // A folder of its own that is gone afterwards, whatever others have left there.
    let trial = Trial::new("7z", &config("%Temp%\\Setup-1.2"), CreateOptions::default());
    write(&trial.path("temp/Setup-1.done/old"), "");
    trial.expect(0, &["/S"]);
    let folder = read(trial.path("result"));
    let temp = fs::canonicalize(trial.path("temp")).unwrap();
    assert!(Path::new(&folder).starts_with(&temp), "{folder}");
    assert!(folder.contains("Setup-"), "{folder}");
    assert_eq!(fs::read_dir(temp).unwrap().count(), 1);

    let missing = Config {
        run: Some("setup.exe".into()),
        ..Config::default()
    };
    let trial = Trial::new("zip", &missing, CreateOptions::default());
    let text = trial.expect(1, &["/S"]);
    assert!(text.contains("“setup.exe” is not there"), "{text}");
    assert!(!trial.path("휴가 photos").exists());
}
