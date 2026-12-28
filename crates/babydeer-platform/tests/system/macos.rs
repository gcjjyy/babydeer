//! Builds an app from the files for the installer and the programs of the test. Uses
//! the home folder of the user, because macOS has only one for its own settings.
//!
//! Since macOS 26.4, the user is asked about types that belong to other apps, and
//! nobody can answer here. The test leaves them alone then.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use babydeer_platform::{refresh, state, undo};

use crate::{MenuAction, Options, Programs, apply, files_in, install, ours, output, started_with};

/// Types that no other app knows.
const UNKNOWN: [&str; 2] = ["egg", "lz4"];
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/\
                          LaunchServices.framework/Support/lsregister";
const ICON: &str = "/System/Library/CoreServices/CoreTypes.bundle/Contents/Resources/\
                    GenericApplicationIcon.icns";
/// All that a shell may read when it starts.
const PROFILES: [&str; 4] = [".zprofile", ".bash_profile", ".bash_login", ".profile"];

pub fn run() {
    let home = env::home_dir().unwrap();
    let folder = home.join("Applications/Baby Deer test");
    let app = folder.join("Baby'Deer & co.app");
    let programs = build(&app);
    let services = home.join("Library/Services");
    let own = services.join("mine.workflow/Contents");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("Info.plist"), "not ours").unwrap();
    // A last line without an end gets one, and keeps it.
    let profile = |name| fs::read_to_string(home.join(name)).map(|text| text.trim_end().to_owned());
    let profiles = || PROFILES.map(|name| profile(name).ok());
    let before = (current(&programs), files_in(&services), profiles());
    println!("{:#?}", before.0);

    // What macOS has given to the app by itself has to stay with it, because giving
    // it up would be another question.
    let given = before.0.iter().filter(|(_, ours, _)| *ours);
    let mut types: Vec<&str> = given.map(|(id, ..)| id.as_str()).collect();
    types.extend(UNKNOWN);
    let asks = version() >= vec![26, 4];
    if !asks {
        types.extend(["zip", "gz"]);
    }
    let after = apply(&programs, &types);
    let mut found = ours(&after);
    found.sort_unstable();
    types.sort_unstable();
    types.dedup();
    assert_eq!(found, types);
    assert!(after.menu.installed, "{:?}", after.menu);
    assert!(after.command_line.installed, "{:?}", after.command_line);
    check_types(
        &programs,
        &folder,
        if asks {
            &UNKNOWN
        } else {
            &["zip", "gz", "egg"]
        },
    );
    check_menu(&programs, &services, &folder);
    check_command(&programs);

    let once = files_in(&services);
    apply(&programs, &types);
    assert_eq!(files_in(&services), once, "nothing is there twice");

    let moved = folder.join("moved.app");
    fs::rename(&app, &moved).unwrap();
    let moved = programs_in(&moved);
    assert!(!state(&moved).unwrap().menu.installed);
    assert!(refresh(&moved, &Options::default()).unwrap());
    assert!(state(&moved).unwrap().menu.installed);
    check_command(&moved);

    undo(&moved).unwrap();
    assert_eq!((current(&moved), files_in(&services), profiles()), before);
    assert!(!home.join(".local/bin/babydeer").is_symlink());
    assert!(!switches().contains("Baby Deer"));
    fs::remove_dir_all(services.join("mine.workflow")).unwrap();
    fs::remove_dir_all(&folder).unwrap();
    println!("macos is right");
}

fn version() -> Vec<u32> {
    let version = output("sw_vers", &["-productVersion"]);
    version.split('.').filter_map(|n| n.parse().ok()).collect()
}

/// Which entries of menus are switched on.
fn switches() -> String {
    output("defaults", &["read", "pbs", "NSServicesStatus"])
}

fn programs_in(app: &Path) -> Programs {
    let folder = app.join("Contents/MacOS");
    Programs {
        gui: Some(folder.join("babydeer-gui")),
        cli: Some(folder.join("babydeer")),
    }
}

/// An app like the one from the installer, as far as macOS cares.
fn build(app: &Path) -> Programs {
    let programs = install(&app.join("Contents/MacOS"));
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/macos");
    let types = fs::read_to_string(resources.join("Info.plist")).unwrap();
    let names = "<dict>\n\
         <key>CFBundleIdentifier</key><string>io.github.gcjjyy.babydeer</string>\n\
         <key>CFBundleName</key><string>Baby Deer</string>\n\
         <key>CFBundleExecutable</key><string>babydeer-gui</string>\n\
         <key>CFBundleIconFile</key><string>icon.icns</string>\n\
         <key>CFBundlePackageType</key><string>APPL</string>\n\
         <key>CFBundleShortVersionString</key><string>0.0.1</string>\n\
         <key>CFBundleVersion</key><string>1</string>\n";
    let info = app.join("Contents/Info.plist");
    fs::write(&info, types.replacen("<dict>", names, 1)).unwrap();
    check_property_list(&info);
    let icon = app.join("Contents/Resources/icon.icns");
    fs::create_dir_all(icon.parent().unwrap()).unwrap();
    fs::copy(ICON, icon).unwrap();
    // The programs carry a signature already, but it does not cover the app.
    let arguments = ["--force", "--deep", "--sign", "-"];
    let signed = Command::new("codesign").args(arguments).arg(app).status();
    assert!(signed.unwrap().success());
    // Finder does the same with every app it copies.
    output(LSREGISTER, &["-f", app.to_str().unwrap()]);
    programs
}

fn check_property_list(path: &Path) {
    let checked = Command::new("plutil").arg("-lint").arg(path).status();
    assert!(checked.unwrap().success(), "{}", path.display());
}

/// Which program opens each type.
fn current(programs: &Programs) -> Vec<(String, bool, Option<String>)> {
    let types = state(programs).unwrap().associations.into_iter();
    types.map(|a| (a.id, a.ours, a.current)).collect()
}

fn check_types(programs: &Programs, folder: &Path, types: &[&str]) {
    for id in types {
        let file = folder.join(format!("a file.{id}"));
        fs::write(&file, "x").unwrap();
        // It may complain, because the program ends without a word.
        let _ = Command::new("open").arg(&file).status();
        // The app gets the file in a message, which the test does not understand.
        assert_eq!(started_with(programs.gui.as_ref()), "[]", "{id}");
    }
}

/// Runs the workflows like Finder does.
fn check_menu(programs: &Programs, services: &Path, folder: &Path) {
    let workflows: Vec<PathBuf> = files_in(services)
        .into_keys()
        .filter(|path| path.extension().is_some_and(|e| e == "workflow"))
        .filter(|path| !path.ends_with("mine.workflow"))
        .collect();
    assert_eq!(workflows.len(), MenuAction::ALL.len() + 1, "{workflows:?}");
    for workflow in &workflows {
        check_property_list(&workflow.join("Contents/Info.plist"));
        check_property_list(&workflow.join("Contents/document.wflow"));
        let icon = fs::read(workflow.join("Contents/Resources/icon.png")).unwrap();
        assert!(icon.starts_with(b"\x89PNG"));
    }
    let switches = switches();
    assert_eq!(
        switches.matches("Baby Deer").count(),
        workflows.len(),
        "{switches}"
    );

    let file = folder.join("a & b.zip");
    fs::write(&file, "x").unwrap();
    for (name, command) in [
        ("extract-here", "Action(ExtractHere)"),
        ("extract-smart", "Action(ExtractSmart)"),
        ("extract-to", "Action(ExtractTo)"),
        ("compress", "Action(Compress)"),
        ("compress-preset", r#"Preset("100% \"mail\" & $HOME's")"#),
    ] {
        let ending = format!("{name}.workflow");
        let workflow = workflows
            .iter()
            .find(|path| {
                // Match the whole action after the sequence number, e.g. 08-compress.
                path.file_name()
                    .and_then(|file| file.to_str())
                    .and_then(|file| file.strip_prefix("babydeer-"))
                    .and_then(|rest| rest.split_once('-'))
                    .is_some_and(|(number, action)| {
                        number.parse::<usize>().is_ok() && action == ending
                    })
            })
            .unwrap_or_else(|| panic!("missing {name} in {workflows:?}"));
        let ran = Command::new("automator")
            .arg("-i")
            .args([&file, workflow])
            .status();
        assert!(ran.unwrap().success());
        assert_eq!(
            started_with(programs.gui.as_ref()),
            format!("{command} [{file:?}]")
        );
    }
}

/// What a new terminal does.
fn check_command(programs: &Programs) {
    let shell = env::var("SHELL").unwrap();
    let status = Command::new(shell)
        .args(["-lc", "babydeer list 'a b.zip'"])
        .status();
    assert!(status.unwrap().success());
    let link = env::home_dir().unwrap().join(".local/bin/babydeer");
    assert_eq!(
        fs::read_link(&link).unwrap(),
        *programs.cli.as_ref().unwrap()
    );
    assert_eq!(
        started_with(programs.cli.as_ref()),
        r#"["list", "a b.zip"]"#
    );
}
