//! Starts the real program in a folder of its own.

#![allow(dead_code, reason = "not every test needs all of it")]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use babydeer_core::{EntryKind, testing::TestBox};
use serde_json::Value;

pub const FILE: EntryKind = EntryKind::File;

/// A folder to work in, and one that stands in for settings, trash, saved
/// passwords and the operating system.
pub struct Place {
    dir: tempfile::TempDir,
}

#[derive(Debug)]
pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
    pub raw: Vec<u8>,
}

impl Run {
    /// Everything went well and nothing was said about it.
    #[track_caller]
    pub fn ok(self) -> String {
        assert_eq!((self.code, self.err.as_str()), (0, ""), "{}", self.out);
        self.out
    }

    /// Failed with this code; returns what was said.
    #[track_caller]
    pub fn fails(self, code: i32) -> String {
        assert_eq!(self.code, code, "{self:?}");
        assert!(
            self.err.starts_with("babydeer: ") || self.err.contains("\nbabydeer: "),
            "{self:?}"
        );
        self.err
    }
}

/// On macOS it is behind a link, but a program sees the real name of the folder that it is
/// started in.
fn folder_for_temporary_files() -> PathBuf {
    let folder = std::env::temp_dir();
    match cfg!(unix) {
        true => fs::canonicalize(folder).unwrap(),
        false => folder,
    }
}

impl Place {
    pub fn new() -> Self {
        let dir = tempfile::tempdir_in(folder_for_temporary_files()).unwrap();
        fs::create_dir(dir.path().join("work")).unwrap();
        fs::create_dir(dir.path().join("state")).unwrap();
        Place { dir }
    }

    /// A place with `a.tbox`, which has two files and a folder.
    pub fn with_archive() -> Self {
        let place = Place::new();
        place.archive(
            "a.tbox",
            &[("one.txt", "first\n"), ("docs/two.txt", "second\nline\n")],
        );
        place
    }

    pub fn path(&self, name: &str) -> PathBuf {
        native(self.dir.path().join("work"), name)
    }

    pub fn state(&self, name: &str) -> PathBuf {
        native(self.dir.path().join("state"), name)
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    pub fn archive(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let entries: Vec<_> = files
            .iter()
            .map(|(n, c)| (*n, FILE, c.as_bytes()))
            .collect();
        self.write(name, TestBox::build(&entries))
    }

    /// All files below a folder, with `/` between the names.
    pub fn files(&self, folder: &str) -> Vec<String> {
        let root = self.path(folder);
        let mut names = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(at) = stack.pop() {
            for item in fs::read_dir(&at).into_iter().flatten() {
                let path = item.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let inside = path.strip_prefix(&root).unwrap();
                    names.push(inside.display().to_string().replace('\\', "/"));
                }
            }
        }
        names.sort();
        names
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(program());
        command.args(args).current_dir(self.path("")).env_clear();
        for (name, value) in self.environment() {
            command.env(name, value);
        }
        command.stdin(Stdio::null());
        command
    }

    /// Nothing of the computer the test runs on.
    pub fn environment(&self) -> Vec<(String, String)> {
        let mut variables = vec![
            // English, also where the system tells the language in another way.
            ("LC_ALL".to_owned(), "C".to_owned()),
            ("TZ".to_owned(), "UTC".to_owned()),
            (
                "BABYDEER_TEST_DIR".to_owned(),
                self.dir.path().join("state").display().to_string(),
            ),
        ];
        // Windows programs do not even start without some of them.
        for name in ["PATH", "SystemRoot", "TEMP", "TMP", "TMPDIR"] {
            if let Ok(value) = std::env::var(name) {
                variables.push((name.to_owned(), value));
            }
        }
        variables
    }

    #[track_caller]
    pub fn run(&self, args: &[&str]) -> Run {
        finish(self.command(args), None)
    }

    #[track_caller]
    pub fn run_with_input(&self, args: &[&str], input: &[u8]) -> Run {
        finish(self.command(args), Some(input))
    }

    #[track_caller]
    pub fn run_with_env(&self, args: &[&str], name: &str, value: &str) -> Run {
        let mut command = self.command(args);
        command.env(name, value);
        finish(command, None)
    }

    /// The document printed with `--json`, after checking its frame.
    #[track_caller]
    pub fn json(&self, args: &[&str]) -> Value {
        let all: Vec<&str> = args.iter().copied().chain(["--json"]).collect();
        check_document(self.run(&all))
    }

    /// Only the data, if everything went well.
    #[track_caller]
    pub fn data(&self, args: &[&str]) -> Value {
        let mut document = self.json(args);
        assert_eq!(document["ok"], true, "{document:#}");
        document["data"].take()
    }

    /// Only the error, and that nothing else came out.
    #[track_caller]
    pub fn error(&self, args: &[&str]) -> Value {
        let mut document = self.json(args);
        assert_eq!(document["ok"], false, "{document:#}");
        document["error"].take()
    }
}

/// Joins them the way the system writes paths, as the program does.
fn native(mut folder: PathBuf, name: &str) -> PathBuf {
    folder.extend(name.split('/'));
    folder
}

pub fn program() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_babydeer"))
}

#[track_caller]
pub fn finish(mut command: Command, input: Option<&[u8]>) -> Run {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().unwrap();
    let input = input.map(<[u8]>::to_vec);
    let writer = child.stdin.take().zip(input).map(|(mut stdin, input)| {
        std::thread::spawn(move || {
            // The program may not want to read all of it.
            let _ = stdin.write_all(&input);
        })
    });
    let output = child.wait_with_output().unwrap();
    if let Some(writer) = writer {
        writer.join().unwrap();
    }
    Run {
        code: output.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8(output.stderr).expect("messages are UTF-8"),
        raw: output.stdout,
    }
}

#[track_caller]
pub fn check_document(run: Run) -> Value {
    assert!(
        run.out.ends_with('\n') && run.out.lines().count() == 1,
        "{run:?}"
    );
    let document: Value = serde_json::from_str(&run.out).unwrap();
    assert_eq!(document["schema"], 1);
    assert_eq!(document["ok"], run.code == 0, "{run:?}");
    assert_eq!(document["ok"], document.get("error").is_none());
    assert!(document["warnings"].is_array());
    if let Some(e) = document.get("error") {
        assert!(!e["code"].as_str().unwrap().is_empty());
        assert!(!e["message"].as_str().unwrap().is_empty());
    }
    document
}
