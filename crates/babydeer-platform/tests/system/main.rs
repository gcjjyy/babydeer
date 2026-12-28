//! Changes the settings of this computer, looks at them with the tools of the
//! system, and takes everything back.
//!
//! This is only for computers that nobody works with, such as the runners of GitHub
//! or a container. Without the variable, nothing happens:
//!
//! ```text
//! BABYDEER_SYSTEM_TESTS=1 cargo test -p babydeer-platform --test system
//! ```
//!
//! The programs registered by the test are copies of the test itself. They write
//! down with which arguments the system starts them.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(windows, allow(unsafe_code, reason = "functions of Windows"))]
mod this_system;

use std::{
    collections::BTreeMap,
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use babydeer_platform::{
    Menu, MenuAction, MenuItem, Options, Outcome, Programs, SystemChange, SystemState, Texts,
    apply_with, menu_call,
};

fn main() {
    let exe = env::current_exe().unwrap();
    // macOS answers with the link by which it was started.
    let exe = if cfg!(target_os = "macos") {
        exe.canonicalize().unwrap()
    } else {
        exe
    };
    if exe
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .starts_with("babydeer")
    {
        write_down(&exe);
    } else if env::var_os("BABYDEER_SYSTEM_TESTS").is_some() {
        this_system::run();
    } else {
        println!("skipped, because this changes the computer: see the top of the file");
    }
}

/// What the desktop app would do.
fn write_down(exe: &Path) {
    let arguments = env::args_os().skip(1);
    let line = match menu_call(arguments) {
        Some(Ok(call)) => format!("{:?} {:?}", call.command, call.paths),
        Some(Err(error)) => format!("error: {error}"),
        None => format!("{:?}", env::args_os().skip(1).collect::<Vec<_>>()),
    };
    let log = fs::File::options()
        .append(true)
        .create(true)
        .open(exe.with_extension("log"));
    writeln!(log.unwrap(), "{line}").unwrap();
}

/// Copies of this program, as if they were installed there.
fn install(folder: &Path) -> Programs {
    let copy = |name: &str| {
        let path = folder.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(env::current_exe().unwrap(), &path).unwrap();
        Some(path)
    };
    Programs {
        gui: copy("babydeer-gui"),
        cli: copy(if cfg!(windows) {
            r"bin\babydeer"
        } else {
            "babydeer"
        }),
    }
}

/// With what a program was started since the last question.
fn started_with(program: Option<&PathBuf>) -> String {
    let log = program.unwrap().with_extension("log");
    let begin = Instant::now();
    while !log.exists() {
        assert!(
            begin.elapsed() < Duration::from_secs(20),
            "{} was not started",
            log.display()
        );
        thread::sleep(Duration::from_millis(50));
    }
    // The line is written at once, but the file exists a moment before.
    thread::sleep(Duration::from_millis(200));
    let text = fs::read_to_string(&log).unwrap();
    fs::remove_file(&log).unwrap();
    text.trim_end().to_owned()
}

fn everything(types: &[&str]) -> SystemChange {
    SystemChange {
        associations: types.iter().map(|&id| id.to_owned()).collect(),
        menu: Menu {
            installed: true,
            items: MenuAction::ALL
                .map(|id| MenuItem { id, enabled: true })
                .to_vec(),
        },
        command_line: true,
    }
}

fn apply(programs: &Programs, types: &[&str]) -> SystemState {
    let options = Options {
        extract_presets: Vec::new(),
        texts: Texts::from_lookup(|key| (key == "extract-here").then(|| "여기에 풀기".to_owned())),
        presets: vec!["100% \"mail\" & $HOME's".to_owned()],
    };
    let Outcome { state, problems } = apply_with(programs, &everything(types), &options).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    state
}

fn ours(state: &SystemState) -> Vec<&str> {
    let ours = state.associations.iter().filter(|a| a.ours);
    ours.map(|a| a.id.as_str()).collect()
}

/// What a tool of the system prints.
fn output(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output();
    let output = output.unwrap_or_else(|e| panic!("{program}: {e}"));
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned()
}

/// All files in a folder, to compare it later.
#[allow(dead_code, reason = "not all systems keep their settings in files")]
fn files_in(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && !path.is_symlink() {
            found.append(&mut files_in(&path));
            found.insert(path, Vec::new());
        } else {
            let content = fs::read(&path).unwrap_or_default();
            found.insert(path, content);
        }
    }
    found
}
