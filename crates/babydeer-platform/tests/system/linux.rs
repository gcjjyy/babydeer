//! Needs the tools of GLib, shared-mime-info, desktop-file-utils and xdg-utils. The
//! home folder is a new one, so that nothing else can happen. Menus are registered for
//! the file managers that are installed; of each there is at least something that has its
//! name.

use std::{
    env, fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::Path,
    process::Command,
};

use babydeer_platform::{refresh, state, undo};

use crate::{Options, Programs, apply, files_in, install, ours, output, started_with};

const TYPES: [&str; 14] = [
    "zip", "7z", "egg", "gz", "zst", "001", "ace", "lz4", "pma", "lcd", "cue", "ccd", "mds", "i00",
];
const FILE_MANAGERS: [&str; 5] = ["dolphin", "nemo", "thunar", "nautilus", "caja"];
const SCENARIO: &str = "BABYDEER_TEST_SCENARIO";

pub fn run() {
    match env::var(SCENARIO).as_deref() {
        Ok("image") => image(),
        Ok("package") => package(),
        _ => {
            for scenario in ["image", "package"] {
                in_new_home(scenario);
            }
            return;
        }
    }
    println!("{} is right", env::var(SCENARIO).unwrap());
}

/// The folders are in the environment, which only a new process can change.
fn in_new_home(scenario: &str) {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("h o'me");
    let system = folder.path().join("usr");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(system.join("share/applications")).unwrap();
    fs::create_dir_all(system.join("bin")).unwrap();
    for name in FILE_MANAGERS {
        let program = system.join("bin").join(name);
        fs::write(&program, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = env::var("PATH").unwrap();
    let status = Command::new(env::current_exe().unwrap())
        .env(SCENARIO, scenario)
        .env("HOME", &home)
        .env("PATH", format!("{}:{path}", system.join("bin").display()))
        .env(
            "XDG_DATA_DIRS",
            format!("{}:/usr/share", system.join("share").display()),
        )
        .env("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("SUDO_UID")
        .status();
    assert!(status.unwrap().success(), "failed: {scenario}");
}

/// A program that belongs to one user, whose home folder has settings already.
fn image() {
    let home = env::home_dir().unwrap();
    let programs = install(&home.join("my $HOME \"apps\""));
    settings_of_the_user(&home);
    let before = files_in(&home);

    let after = apply(&programs, &TYPES);
    let mut expected = TYPES.to_vec();
    expected.sort_by_key(|id| after.associations.iter().position(|a| a.id == *id));
    assert_eq!(ours(&after), expected);
    check_types(
        &programs,
        &home,
        "io.github.gcjjyy.babydeer.desktop",
        &after,
    );
    check_scripts(&programs, &home);
    let entry = home.join(".local/share/applications/io.github.gcjjyy.babydeer.desktop");
    assert_eq!(
        output("desktop-file-validate", &[entry.to_str().unwrap()]),
        ""
    );
    let command = after.command_line.path.unwrap();
    assert_eq!(
        command.canonicalize().unwrap(),
        programs.cli.clone().unwrap()
    );

    let once = files_in(&home);
    apply(&programs, &TYPES);
    assert!(
        files_in(&home).keys().eq(once.keys()),
        "nothing is there twice"
    );
    let mut fewer = apply(&programs, &["egg"]);
    assert_eq!(ours(&fewer), ["egg"]);
    let zip = fewer.associations.remove(0);
    assert_eq!(zip.current.as_deref(), Some("Mine"));

    let gone = programs.gui.clone().unwrap();
    let moved = Programs {
        gui: Some(home.join("babydeer-gui")),
        cli: programs.cli.clone(),
    };
    fs::rename(&gone, moved.gui.as_ref().unwrap()).unwrap();
    assert_eq!(ours(&state(&moved).unwrap()), Vec::<&str>::new());
    assert!(refresh(&moved, &Options::default()).unwrap());
    let repaired = state(&moved).unwrap();
    assert_eq!(
        (ours(&repaired), repaired.menu.installed),
        (vec!["egg"], true)
    );
    fs::rename(moved.gui.as_ref().unwrap(), &gone).unwrap();

    undo(&programs).unwrap();
    // A cache of KDE, which every program renews that finds it outdated.
    let _ = fs::remove_dir_all(home.join(".cache"));
    let left = files_in(&home);
    let differences = before
        .iter()
        .filter(|(path, content)| left.get(*path) != Some(content));
    let more = left.iter().filter(|(path, _)| !before.contains_key(*path));
    // File managers create these folders themselves.
    let empty = [
        ".local/bin",
        ".local/share/nautilus",
        ".config/Thunar",
        ".config/caja",
    ];
    let unexpected: Vec<&Path> = differences
        .chain(more)
        .map(|(path, _)| path.as_path())
        .filter(|path| path.is_file() || !empty.iter().any(|e| path.starts_with(home.join(e))))
        .collect();
    assert_eq!(unexpected, Vec::<&Path>::new());
}

/// Things that must still be there in the end.
fn settings_of_the_user(home: &Path) {
    let write = |name: &str, text: &str| {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let share = ".local/share";
    write(
        &format!("{share}/applications/mine.desktop"),
        "[Desktop Entry]\nType=Application\nName=Mine\nExec=true %f\nMimeType=application/zip;\n",
    );
    write(
        &format!("{share}/mime/packages/mine.xml"),
        "<?xml version=\"1.0\"?>\n\
         <mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n\
         <mime-type type=\"application/x-mine\"><comment>Mine</comment>\
         <glob pattern=\"*.mine\"/></mime-type>\n</mime-info>\n",
    );
    write(
        &format!("{share}/nemo/actions/mine.nemo_action"),
        "[Nemo Action]\nName=Mine\n",
    );
    write(
        &format!("{share}/kio/servicemenus/mine.desktop"),
        "[Desktop Entry]\n",
    );
    write(
        &format!("{share}/nautilus/scripts/Baby Deer/mine"),
        "#!/bin/sh\n",
    );
    write(
        ".config/Thunar/uca.xml",
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n<action>\n\
         \t<name>Mine</name>\n\t<command>true %f</command>\n</action>\n</actions>",
    );
    // Many people keep their settings in a collection, with links to it.
    write(
        "dots/mimeapps.list",
        "[Added Associations]\napplication/zip=mine.desktop;\n\n[Default Applications]\n\
         # a remark\napplication/zip=mine.desktop\ntext/plain=mine.desktop;\n\n\
         [Removed Associations]\nimage/png=mine.desktop;\n",
    );
    symlink("../dots/mimeapps.list", home.join(".config/mimeapps.list")).unwrap();
    let share = home.join(share);
    output(
        "update-mime-database",
        &[share.join("mime").to_str().unwrap()],
    );
    output(
        "update-desktop-database",
        &[share.join("applications").to_str().unwrap()],
    );
}

/// Double clicks, as GLib and the tools of the desktops understand them.
fn check_types(programs: &Programs, home: &Path, id: &str, state: &crate::SystemState) {
    let folder = tempfile::tempdir_in(home).unwrap();
    for association in &state.associations {
        for extension in &association.extensions {
            let file = folder.path().join(format!("a b.{extension}"));
            fs::write(&file, "x").unwrap();
            let file = file.to_str().unwrap();
            let info = output("gio", &["info", "-a", "standard::content-type", file]);
            let (_, mime) = info.rsplit_once(' ').unwrap();
            assert_ne!(mime, "text/plain", "{extension} is unknown");
            let opener = output("gio", &["mime", mime]);
            let opener = opener.lines().next().unwrap_or_default().to_owned();
            assert_eq!(
                opener.ends_with(id),
                association.ours,
                "{extension}: {mime}: {opener}"
            );
        }
    }
    let file = folder.path().join("a b.tar.gz");
    output("gio", &["open", file.to_str().unwrap()]);
    let expected = format!("[{:?}]", file.to_str().unwrap());
    assert_eq!(started_with(programs.gui.as_ref()), expected);
}

/// Scripts are the only entries that can be used without a file manager.
fn check_scripts(programs: &Programs, home: &Path) {
    let scripts = home.join(".local/share/nautilus/scripts/Baby Deer");
    if fs::read_dir(&scripts).is_ok_and(|entries| entries.count() < 2) {
        println!("without GNOME Files, or with nautilus-python: its scripts are not tested");
        return;
    }
    let run = |name: &str| {
        let script = scripts.join(name);
        assert_eq!(
            fs::metadata(&script).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let status = Command::new(script)
            .arg("ignored")
            .env(
                "NAUTILUS_SCRIPT_SELECTED_FILE_PATHS",
                "/tmp/a  b*.zip\n/tmp/c'd $x.egg\n",
            )
            .status();
        assert!(status.unwrap().success());
        started_with(programs.gui.as_ref())
    };
    let paths = r#"["/tmp/a  b*.zip", "/tmp/c'd $x.egg"]"#;
    assert_eq!(run("여기에 풀기"), format!("Action(ExtractHere) {paths}"));
    assert_eq!(
        run("Smart extract"),
        format!("Action(ExtractSmart) {paths}")
    );
    assert_eq!(run("Extract to…"), format!("Action(ExtractTo) {paths}"));
    let preset = "Compress: 100% \"mail\" & $HOME's";
    assert_eq!(
        run(preset),
        format!("Preset(\"100% \\\"mail\\\" & $HOME's\") {paths}")
    );
}

/// A package brings the entry and the types for all users.
fn package() {
    let home = env::home_dir().unwrap();
    let system = home.parent().unwrap().join("usr");
    let programs = install(&system.join("bin"));
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/linux");
    for (name, folder) in [
        ("babydeer.desktop", "share/applications"),
        ("babydeer.xml", "share/mime/packages"),
    ] {
        fs::create_dir_all(system.join(folder)).unwrap();
        fs::copy(resources.join(name), system.join(folder).join(name)).unwrap();
    }
    output(
        "update-mime-database",
        &[system.join("share/mime").to_str().unwrap()],
    );
    let applications = system.join("share/applications");
    output("update-desktop-database", &[applications.to_str().unwrap()]);

    let before = state(&programs).unwrap();
    assert!(before.command_line.installed);
    assert!(
        ours(&before).contains(&"egg"),
        "nobody else knows this type"
    );
    let after = apply(&programs, &TYPES);
    let mut expected = TYPES.to_vec();
    expected.sort_by_key(|id| after.associations.iter().position(|a| a.id == *id));
    assert_eq!(ours(&after), expected);
    check_types(&programs, &home, "babydeer.desktop", &after);
    let query = output("xdg-mime", &["query", "default", "application/x-egg"]);
    assert_eq!(query, "babydeer.desktop");
    assert!(!home.join(".local/share/applications").exists());
    assert!(!home.join(".local/share/mime").exists());

    undo(&programs).unwrap();
    let _ = fs::remove_dir_all(home.join(".cache"));
    let left = files_in(&home);
    assert!(left.keys().all(|path| path.is_dir()), "{:?}", left.keys());
    assert_eq!(state(&programs).unwrap(), before);
}
