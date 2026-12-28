//! Whole changes in a home folder made up for the test. The real functions of macOS
//! are used by `tests/system`.

use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
};

use tempfile::TempDir;

use super::{mac::pretended::Pretended, *};
use crate::{
    MenuAction, MenuItem, Texts,
    table::{System, choices},
};

struct Computer {
    folder: TempDir,
    user: User,
    mac: Pretended,
    programs: Programs,
}

impl Computer {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let user = User::for_tests(folder.path());
        let mac = Pretended::default();
        let programs = install(&folder.path().join("My Apps/Baby Deer.app"));
        let computer = Computer {
            folder,
            user,
            mac,
            programs,
        };
        let (ours, utility) = (computer.app(), computer.other_app("Archive Utility.app"));
        computer.other_app("Keka.app");
        let mut apps = computer.mac.apps.borrow_mut();
        for extension in ["zip", "tar", "gz", "tgz", "bz2", "xz"] {
            apps.insert(extension.to_owned(), vec![utility.clone(), ours.clone()]);
        }
        let types = choices(System::Macos).flatten();
        for extension in types.flat_map(|t| t.last_extensions()) {
            apps.entry(extension.to_owned())
                .or_insert_with(|| vec![ours.clone()]);
        }
        drop(apps);
        computer
    }

    fn app(&self) -> PathBuf {
        app_of(self.programs.gui.as_ref().unwrap())
            .unwrap()
            .to_owned()
    }

    fn other_app(&self, name: &str) -> PathBuf {
        let app = self.folder.path().join(name);
        fs::create_dir_all(&app).unwrap();
        app
    }

    fn apply(&self, types: &[&str]) -> (SystemState, Vec<Part>) {
        let actions = [
            MenuAction::Compress,
            MenuAction::Open,
            MenuAction::ExtractHere,
        ];
        let change = SystemChange {
            associations: types.iter().map(|&id| id.to_owned()).collect(),
            menu: Menu {
                installed: true,
                items: actions.map(|id| MenuItem { id, enabled: true }).to_vec(),
            },
            command_line: true,
        };
        let options = Options {
            presets: vec!["Cats & \"dogs\"".to_owned()],
            ..Options::default()
        };
        let results = apply_in(&self.mac, &self.user, &self.programs, &change, &options);
        let failed = results.into_iter().filter(|(_, result)| result.is_err());
        (self.state(), failed.map(|(part, _)| part).collect())
    }

    fn state(&self) -> SystemState {
        state_in(&self.mac, &self.user, &self.programs)
    }

    fn questions(&self) -> Vec<String> {
        self.mac.questions.take()
    }

    /// Everything in the home folder.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut folders = vec![self.user.home.clone()];
        while let Some(folder) = folders.pop() {
            for path in files::entries(&folder) {
                if path.is_dir() {
                    folders.push(path.clone());
                }
                let content = fs::read(&path).unwrap_or_default();
                found.insert(path, content);
            }
        }
        found
    }
}

fn install(app: &Path) -> Programs {
    let folder = app.join("Contents/MacOS");
    fs::create_dir_all(&folder).unwrap();
    for name in ["babydeer-gui", "babydeer"] {
        fs::write(folder.join(name), "").unwrap();
    }
    Programs {
        gui: Some(folder.join("babydeer-gui")),
        cli: Some(folder.join("babydeer")),
    }
}

fn ours(state: &SystemState) -> Vec<&str> {
    let ours = state.associations.iter().filter(|a| a.ours);
    ours.map(|a| a.id.as_str()).collect()
}

#[test]
fn everything_is_the_same_afterwards() {
    let computer = Computer::new();
    let home = &computer.user.home;
    files::write(&home.join(".zprofile"), "export A=1\n", false).unwrap();
    files::write(
        &home.join("Library/Services/mine.workflow/Contents/Info.plist"),
        "x",
        false,
    )
    .unwrap();
    let before = computer.files();
    let state = computer.state();
    assert_eq!(ours(&state), Vec::<&str>::new());
    assert!(!state.menu.installed && !state.command_line.installed);
    let zip = state.associations.iter().find(|a| a.id == "zip").unwrap();
    assert_eq!(zip.current.as_deref(), Some("Archive Utility"));

    computer.mac.patience.set(100);
    let (state, failed) = computer.apply(&["zip", "gz", "egg"]);
    assert_eq!((ours(&state), failed), (vec!["zip", "egg", "gz"], vec![]));
    assert_eq!(
        computer.questions(),
        ["zip", "gz", "tgz"],
        "nobody else knows egg"
    );
    assert!(state.menu.installed);
    let labels = computer.mac.switches.borrow().clone();
    let expected = [
        "Baby Deer: Compress: Cats & \"dogs\"",
        "Baby Deer: Compress…",
        "Baby Deer: Extract here",
        "Open with Baby Deer",
    ];
    assert!(labels.iter().eq(expected), "{labels:?}");
    let profile = fs::read_to_string(home.join(".zprofile")).unwrap();
    assert!(profile.contains(".local/bin"));

    let (once, updates) = (computer.files(), computer.mac.updates.get());
    computer.apply(&["zip", "gz", "egg"]);
    assert_eq!(computer.files(), once);
    assert_eq!(computer.mac.updates.get(), updates, "nothing is new");
    assert_eq!(computer.questions(), Vec::<String>::new());

    let (state, failed) = computer.apply(&["egg"]);
    assert_eq!((ours(&state), failed), (vec!["egg"], vec![]));
    let zip = computer.mac.app_for("zip").unwrap();
    assert!(zip.ends_with("Archive Utility.app"));

    computer.apply(&["zip"]);
    // As if this had been tried before and was interrupted.
    let workflow = "Library/Services/babydeer-01-open.workflow/Contents/document.wflow";
    fs::remove_file(home.join(workflow)).unwrap();
    undo_in(&computer.mac, &computer.user, &computer.programs).unwrap();
    assert_eq!(computer.mac.app_for("zip"), Some(zip));
    assert!(computer.mac.switches.borrow().is_empty());
    let mut after = computer.files();
    // Both are meant for all programs.
    for shared in [".local/bin", ".local", "Library/Application Support"] {
        after.remove(&home.join(shared));
    }
    assert_eq!(after, before);
}

#[test]
fn a_refusal_ends_the_questions() {
    let computer = Computer::new();
    let (state, failed) = computer.apply(&["zip", "tar", "egg"]);
    assert_eq!(
        (ours(&state), failed),
        (vec!["egg"], vec![Part::Associations])
    );
    assert_eq!(computer.questions(), ["zip"], "none is needed for egg");
    computer.mac.patience.set(1);
    let (state, failed) = computer.apply(&["zip", "tar", "gz", "egg"]);
    assert_eq!(
        (ours(&state), failed),
        (vec!["zip", "egg"], vec![Part::Associations])
    );
    assert_eq!(computer.questions(), ["zip", "tar"]);
    assert!(state.menu.installed, "the other parts are done");
    // The user would like to keep it, too.
    undo_in(&computer.mac, &computer.user, &computer.programs).unwrap_err();
    assert_eq!(ours(&computer.state()), ["zip"]);
    assert!(!computer.state().menu.installed);
    computer.mac.patience.set(1);
    undo_in(&computer.mac, &computer.user, &computer.programs).unwrap();
    assert_eq!(ours(&computer.state()), Vec::<&str>::new());
}

#[test]
fn types_go_to_a_program_that_still_exists() {
    let computer = Computer::new();
    computer.mac.patience.set(100);
    let keka = computer.other_app("Keka.app");
    computer
        .mac
        .apps
        .borrow_mut()
        .get_mut("zip")
        .unwrap()
        .insert(0, keka.clone());
    computer.apply(&["zip"]);
    fs::remove_dir_all(&keka).unwrap();
    computer
        .mac
        .apps
        .borrow_mut()
        .get_mut("zip")
        .unwrap()
        .retain(|app| *app != keka);
    let (state, failed) = computer.apply(&[]);
    assert_eq!((ours(&state), failed), (vec![], vec![]));
    assert_eq!(
        state.associations[0].current.as_deref(),
        Some("Archive Utility")
    );
}

#[test]
fn a_moved_app_is_noticed_and_repaired() {
    let mut computer = Computer::new();
    computer.mac.patience.set(100);
    computer.apply(&["zip"]);
    let copy = install(&computer.folder.path().join("Copy/Baby Deer.app"));
    let refresh = |computer: &Computer, programs: &Programs| {
        let options = Options {
            texts: Texts::from_lookup(|key| (key == "program").then(|| "아기사슴".to_owned())),
            ..Options::default()
        };
        refresh_in(&computer.mac, &computer.user, programs, &options).unwrap()
    };
    refresh(&computer, &copy);
    assert!(
        computer.state().menu.installed,
        "the first one is still there"
    );

    fs::remove_dir_all(computer.app()).unwrap();
    computer.programs = copy;
    assert!(!computer.state().menu.installed);
    assert!(refresh(&computer, &computer.programs));
    let state = computer.state();
    assert!(state.menu.installed);
    assert_eq!(ours(&state), ["zip"]);
    let labels = computer.mac.switches.borrow().clone();
    assert!(
        labels.iter().all(|label| label.starts_with("아기사슴: ")),
        "{labels:?}"
    );
    let link = fs::read_link(computer.user.home.join(".local/bin/babydeer")).unwrap();
    assert_eq!(Some(link), computer.programs.cli);
}

/// The app can be closed while it writes its entries again after an update.
#[test]
fn an_interruption_loses_no_entries() {
    let computer = Computer::new();
    let (before, _) = computer.apply(&[]);
    let options = Options {
        texts: Texts::from_lookup(|key| (key == "program").then(|| "아기사슴".to_owned())),
        ..Options::default()
    };
    let refresh = || refresh_in(&computer.mac, &computer.user, &computer.programs, &options);
    computer.mac.is_interrupted.set(true);
    catch_unwind(AssertUnwindSafe(refresh)).unwrap_err();
    computer.mac.is_interrupted.set(false);
    assert!(refresh().unwrap());
    let state = computer.state();
    assert_eq!(state.menu, before.menu);
    let labels = computer.mac.switches.borrow().clone();
    assert!(
        labels.iter().all(|label| label.starts_with("아기사슴: ")),
        "{labels:?}"
    );
}

#[test]
fn a_failure_does_not_stop_the_rest() {
    let mut computer = Computer::new();
    computer.apply(&[]);
    // A folder where a file should be.
    let services = computer.user.home.join("Library/Services");
    let damaged = files::entries(&services).remove(0);
    let damaged = damaged.join("Contents/document.wflow");
    fs::remove_file(&damaged).unwrap();
    fs::create_dir(&damaged).unwrap();

    let copy = install(&computer.folder.path().join("Copy/Baby Deer.app"));
    fs::remove_dir_all(computer.app()).unwrap();
    computer.programs = copy;
    let options = Options::default();
    refresh_in(&computer.mac, &computer.user, &computer.programs, &options).unwrap_err();
    let link = computer.user.home.join(".local/bin/babydeer");
    assert_eq!(fs::read_link(&link).ok(), computer.programs.cli);

    let updates = computer.mac.updates.take();
    undo_in(&computer.mac, &computer.user, &computer.programs).unwrap_err();
    assert_eq!(files::entries(&services).len(), 1);
    assert_eq!((updates, computer.mac.updates.get()), (2, 1));
    assert!(!link.is_symlink());
}

/// The command can also be installed without the app.
#[test]
fn the_command_alone_gives_types_back() {
    let computer = Computer::new();
    let before = computer.mac.app_for("zip");
    computer.mac.patience.set(1);
    computer.apply(&["zip"]);
    let command = Programs {
        gui: None,
        cli: computer.programs.cli.clone(),
    };
    undo_in(&computer.mac, &computer.user, &command).unwrap_err();
    assert_eq!(ours(&computer.state()), ["zip"]);
    computer.mac.patience.set(1);
    undo_in(&computer.mac, &computer.user, &command).unwrap();
    assert_eq!(computer.mac.app_for("zip"), before);
}

#[test]
fn a_program_without_an_app_only_has_the_command() {
    let mut computer = Computer::new();
    let folder = computer.folder.path().join("target/debug");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("babydeer"), "").unwrap();
    computer.programs = Programs {
        gui: Some(folder.join("babydeer-gui")),
        cli: Some(folder.join("babydeer")),
    };
    let (state, failed) = computer.apply(&["zip"]);
    assert_eq!(failed, [Part::Menu, Part::Associations]);
    assert_eq!(state.associations, []);
    assert!(state.command_line.path.is_some());
}

#[test]
fn finder_recognises_declared_types_and_refresh_restores_missing_services() {
    let computer = Computer::new();
    computer.apply(&[]);
    let services = computer.user.home.join("Library/Services");
    let contents = services.join("babydeer-02-extract-here.workflow/Contents");
    let info = fs::read_to_string(contents.join("Info.plist")).unwrap();
    for id in [
        "public.zip-archive",
        "test.zip",
        "io.github.gcjjyy.babydeer.egg-archive",
    ] {
        assert!(info.contains(&format!("<string>{id}</string>")), "{id}");
    }
    assert!(!info.contains("<string>public.data</string>"));

    computer.mac.switches.borrow_mut().clear();
    let updates = computer.mac.updates.get();
    computer.apply(&[]);
    assert!(
        computer
            .mac
            .switches
            .borrow()
            .contains("Baby Deer: Extract here")
    );
    assert!(computer.mac.updates.get() > updates);

    let workflow = contents.join("document.wflow");
    fs::remove_file(&workflow).unwrap();
    refresh_in(
        &computer.mac,
        &computer.user,
        &computer.programs,
        &Options::default(),
    )
    .unwrap();
    assert!(
        fs::read_to_string(workflow)
            .unwrap()
            .contains("extract-here")
    );
}

#[test]
fn refresh_does_not_bring_back_a_menu_that_is_removed_meanwhile() {
    let computer = Computer::new();
    computer.apply(&[]);
    let services = computer.user.home.join("Library/Services");
    assert!(!files::entries(&services).is_empty());
    *computer.mac.removed_meanwhile.borrow_mut() = Some(services.clone());
    refresh_in(
        &computer.mac,
        &computer.user,
        &computer.programs,
        &Options::default(),
    )
    .unwrap();
    assert!(computer.mac.removed_meanwhile.borrow().is_none());
    assert!(!services.exists());
}

#[test]
fn an_old_finder_menu_keeps_smart_extraction_only_until_disabled() {
    let computer = Computer::new();
    computer.apply(&[]);
    let file = computer
        .user
        .home
        .join("Library/Services/babydeer-02-extract-here.workflow/Contents/Info.plist");
    let info = fs::read_to_string(&file)
        .unwrap()
        .replace("BabyDeerAction", "Legacy");
    fs::write(file, info).unwrap();
    let smart = || {
        computer
            .state()
            .menu
            .items
            .iter()
            .any(|item| item.enabled && item.id == MenuAction::ExtractSmart)
    };
    assert!(smart());
    refresh_in(
        &computer.mac,
        &computer.user,
        &computer.programs,
        &Options::default(),
    )
    .unwrap();
    assert!(smart());
    computer.apply(&[]);
    assert!(!smart());
}
