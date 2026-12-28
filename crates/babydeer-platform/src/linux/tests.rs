//! Whole changes in a home folder made up for the test, with the programs of
//! another desktop next to it. The real tools are used by `tests/system`.

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt as _, symlink},
    path::PathBuf,
};

use tempfile::TempDir;

use super::{places::Places, *};
use crate::{MenuAction, MenuItem, Texts, table::APP_ID};

struct Computer {
    folder: TempDir,
    places: Places,
}

impl Computer {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::for_tests(folder.path());
        let computer = Computer { folder, places };
        let types = "50:application/zip:*.zip\n50:application/zip:*.zipx\n\
                     50:application/vnd.rar:*.rar\n50:application/gzip:*.gz\n\
                     50:application/x-compressed-tar:*.tar.gz\n\
                     50:application/x-compressed-tar:*.tgz\n";
        computer.write("usr/share/mime/globs2", types);
        computer.write("usr/bin/roller", "");
        computer.entry("roller.desktop", "roller");
        computer.write(
            "usr/share/applications/mimeinfo.cache",
            "[MIME Cache]\napplication/zip=roller.desktop;\napplication/gzip=roller.desktop;\n",
        );
        for manager in ["dolphin", "nemo", "thunar", "nautilus", "caja"] {
            computer.write(&format!("usr/bin/{manager}"), "");
        }
        computer
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn entry(&self, name: &str, program: &str) {
        let text = format!("[Desktop Entry]\nName=The {program}\nExec={program} %F\nIcon=i\n");
        self.write(&format!("usr/share/applications/{name}"), &text);
    }

    /// The deb package: its entry lists all types.
    fn install_package(&self) -> Programs {
        self.entry("babydeer.desktop", "babydeer-gui");
        self.write(
            "usr/share/applications/mimeinfo.cache",
            "[MIME Cache]\napplication/zip=roller.desktop;babydeer.desktop;\n\
             application/gzip=roller.desktop;\napplication/vnd.rar=babydeer.desktop;\n",
        );
        Programs {
            gui: Some(self.write("usr/bin/babydeer-gui", "")),
            cli: Some(self.write("usr/bin/babydeer", "")),
        }
    }

    /// A program that is only one file, somewhere in the home folder.
    fn image(&self, name: &str) -> Programs {
        let file = self.write(name, "");
        Programs {
            gui: Some(file.clone()),
            cli: Some(file),
        }
    }

    fn apply(&self, programs: &Programs, types: &[&str]) -> SystemState {
        let options = Options {
            presets: vec!["For mail".to_owned()],
            ..Options::default()
        };
        let results = apply_in(&self.places, programs, &change(types), &options);
        for (part, result) in results {
            assert!(result.is_ok(), "{part:?}: {result:?}");
        }
        state_in(&self.places, programs)
    }

    /// Everything in the home folder.
    fn home(&self) -> BTreeMap<PathBuf, String> {
        let mut found = BTreeMap::new();
        let mut folders = vec![self.places.user.home.clone()];
        while let Some(folder) = folders.pop() {
            for path in files::entries(&folder) {
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let text = fs::read_to_string(&path).unwrap_or_default();
                    found.insert(path, text);
                }
            }
        }
        found
    }

    fn choices(&self) -> String {
        fs::read_to_string(self.path("home/.config/mimeapps.list")).unwrap_or_default()
    }
}

fn change(types: &[&str]) -> SystemChange {
    let actions = [
        MenuAction::Compress,
        MenuAction::ExtractHere,
        MenuAction::Open,
    ];
    SystemChange {
        associations: types.iter().map(|&id| id.to_owned()).collect(),
        menu: Menu {
            installed: true,
            items: actions.map(|id| MenuItem { id, enabled: true }).to_vec(),
        },
        command_line: true,
    }
}

fn ours(state: &SystemState) -> Vec<&str> {
    let ours = state.associations.iter().filter(|a| a.ours);
    ours.map(|a| a.id.as_str()).collect()
}

#[test]
fn an_image_leaves_no_trace() {
    let computer = Computer::new();
    computer.write(
        "home/.config/mimeapps.list",
        "[Default Applications]\ntext/plain=vi.desktop\n",
    );
    computer.write(
        "home/.local/share/nemo/actions/mine.nemo_action",
        "[Nemo Action]\n",
    );
    computer.write(
        "home/.local/share/nautilus/scripts/Baby Deer/My script",
        "#!/bin/sh\n",
    );
    for picture in desktop::pictures() {
        computer.write(&format!("mounted/usr/share/{picture}"), "<svg/>\n");
    }
    let pictures = "home/.local/share/icons/hicolor/scalable/mimetypes";
    computer.write(&format!("{pictures}/application-x-bh.svg"), "not ours");
    let programs = computer.image("home/Apps/Baby Deer.AppImage");
    let before = computer.home();

    let state = state_in(&computer.places, &programs);
    assert_eq!(ours(&state), Vec::<&str>::new());
    assert!(!state.menu.installed);
    let zip = &state.associations[0];
    assert_eq!(
        (zip.id.as_str(), zip.current.as_deref()),
        ("zip", Some("The roller"))
    );

    let state = computer.apply(&programs, &["zip", "gz", "egg", "tar"]);
    assert_eq!(ours(&state), ["zip", "egg", "tar", "gz"]);
    assert!(state.menu.installed);
    let enabled: Vec<MenuAction> = state
        .menu
        .items
        .iter()
        .filter(|i| i.enabled)
        .map(|i| i.id)
        .collect();
    // The two kinds of entries are in two files.
    assert_eq!(
        enabled,
        [
            MenuAction::ExtractHere,
            MenuAction::Open,
            MenuAction::Compress
        ]
    );
    assert_eq!(
        state.command_line.path,
        Some(computer.path("home/.local/bin/babydeer"))
    );

    let types = format!("home/.local/share/mime/packages/{APP_ID}.xml");
    let types = fs::read_to_string(computer.path(&types)).unwrap();
    assert!(types.contains("<generic-icon name=\"application-x-egg\"/>"));
    let egg = computer.path(pictures).join("application-x-egg.svg");
    assert!(egg.exists());

    let once = computer.home();
    computer.apply(&programs, &["zip", "gz", "egg", "tar"]);
    assert_eq!(computer.home(), once, "nothing is there twice");
    let state = computer.apply(&programs, &["egg"]);
    assert_eq!(ours(&state), ["egg"]);

    undo_in(&computer.places, &programs).unwrap();
    assert_eq!(computer.home(), before);
}

#[test]
fn a_package_brings_its_own_entry() {
    let computer = Computer::new();
    let programs = computer.install_package();
    let state = state_in(&computer.places, &programs);
    assert_eq!(ours(&state), ["rar"], "nobody else knows it");
    assert!(state.command_line.installed);

    let state = computer.apply(&programs, &["zip"]);
    assert_eq!(
        ours(&state),
        ["zip"],
        "types that are not wanted are given up"
    );
    let choices = computer.choices();
    assert!(choices.contains("\napplication/zip=babydeer.desktop;\n"));
    assert!(choices.contains("[Removed Associations]\napplication/vnd.rar=babydeer.desktop;\n"));
    assert!(!computer.path("home/.local/share/applications").exists());
    assert!(!computer.path("home/.local/bin").exists());

    let state = computer.apply(&programs, &["rar"]);
    assert_eq!(ours(&state), ["rar"]);
    assert_eq!(state.associations[0].current.as_deref(), Some("The roller"));
    undo_in(&computer.places, &programs).unwrap();
    assert_eq!(computer.home(), BTreeMap::new());
}

#[test]
fn a_moved_program_is_noticed_and_repaired() {
    let computer = Computer::new();
    let old = computer.image("home/Downloads/BabyDeer.AppImage");
    computer.apply(&old, &["zip", "egg"]);
    // Meanwhile the user has chosen another program for one of the types.
    let choices = computer.choices().replace(
        "application/x-egg=io.github.gcjjyy.babydeer.desktop;",
        "application/x-egg=roller.desktop;io.github.gcjjyy.babydeer.desktop;",
    );
    computer.write("home/.config/mimeapps.list", &choices);

    let new = computer.image("home/Apps/BabyDeer.AppImage");
    let options = Options {
        texts: Texts::from_lookup(|key| (key == "extract-here").then(|| "여기에 풀기".to_owned())),
        ..Options::default()
    };
    assert!(!refresh_in(&computer.places, &new, &options).unwrap());
    let state = state_in(&computer.places, &old);
    assert_eq!(ours(&state), ["zip"], "the first program is still there");

    fs::remove_file(old.gui.as_ref().unwrap()).unwrap();
    let state = state_in(&computer.places, &new);
    assert_eq!((ours(&state), state.menu.installed), (vec![], false));
    assert_eq!(state.command_line, crate::CommandLine::default());

    assert!(refresh_in(&computer.places, &new, &options).unwrap());
    let state = state_in(&computer.places, &new);
    assert_eq!(ours(&state), ["zip"]);
    assert!(state.menu.installed);
    assert_eq!(
        state.command_line.path,
        Some(computer.path("home/.local/bin/babydeer"))
    );
    let menus = computer.home();
    let translated = |text: &&String| text.contains("Name=여기에 풀기\n");
    assert_eq!(
        menus.values().filter(translated).count(),
        1,
        "in Dolphin's menu"
    );

    // Now there is a package, and the image is not needed any more.
    fs::remove_file(new.gui.as_ref().unwrap()).unwrap();
    let package = computer.install_package();
    assert!(refresh_in(&computer.places, &package, &options).unwrap());
    let state = state_in(&computer.places, &package);
    assert!(ours(&state).contains(&"zip"));
    assert!(!computer.path("home/.local/share/applications").exists());
    undo_in(&computer.places, &package).unwrap();
    assert!(!refresh_in(&computer.places, &package, &options).unwrap());
}

#[test]
fn the_command_alone_changes_nothing_else() {
    let computer = Computer::new();
    let programs = Programs {
        gui: None,
        cli: Some(computer.write("home/tools/babydeer", "")),
    };
    let state = computer.apply(&programs, &["zip"]);
    assert!(state.associations.is_empty() && !state.menu.installed);
    assert_eq!(computer.home().len(), 1 + 1);
}

#[test]
fn a_bad_folder_only_stops_what_needs_it() {
    let computer = Computer::new();
    let programs = computer.image("home/100% free/BabyDeer.AppImage");
    let results = apply_in(
        &computer.places,
        &programs,
        &change(&["zip"]),
        &Options::default(),
    );
    let failed: Vec<Part> = results
        .iter()
        .filter(|(_, result)| result.is_err())
        .map(|(part, _)| *part)
        .collect();
    assert_eq!(failed, [Part::Associations, Part::Menu]);
    assert!(
        state_in(&computer.places, &programs)
            .command_line
            .path
            .is_some()
    );
}

/// File managers write what the user chooses there into the same file.
#[test]
fn choices_made_elsewhere_stay() {
    let mut computer = Computer::new();
    let image = computer.image("home/Apps/BabyDeer.AppImage");
    computer.apply(&image, &["zip", "gz"]);
    let own = format!("{APP_ID}.desktop");
    // Baby Deer for a type that is not in its settings, and another program for some of
    // the files with one type of the settings.
    let choices = computer.choices().replace(
        &format!("application/x-compressed-tar={own};"),
        &format!("application/x-compressed-tar=roller.desktop\napplication/x-cbz={own};x.desktop"),
    );
    assert!(choices.contains("cbz"));
    computer.write("home/.config/mimeapps.list", &choices);
    let options = Options::default();
    assert!(refresh_in(&computer.places, &image, &options).unwrap());
    assert_eq!(computer.choices(), choices);

    // One desktop has a list that is more important, at least for now.
    computer.places.desktops = vec!["xfce".to_owned()];
    let list = "[Default Applications]\napplication/zip=roller.desktop\n";
    let list = computer.write("home/.config/xfce-mimeapps.list", list);
    assert!(refresh_in(&computer.places, &image, &options).unwrap());
    assert_eq!(computer.choices(), choices);
    fs::remove_file(list).unwrap();

    // The next version comes as a package, and its entry has another name.
    fs::remove_file(image.gui.unwrap()).unwrap();
    let package = computer.install_package();
    assert!(refresh_in(&computer.places, &package, &options).unwrap());
    assert_eq!(
        computer.choices(),
        choices.replace(&own, "babydeer.desktop")
    );

    let state = computer.apply(&package, &["zip"]);
    assert_eq!(ours(&state), ["zip"]);
    let choices = computer.choices();
    assert!(choices.contains("application/x-cbz=babydeer.desktop;x.desktop\n"));
    assert!(!choices.contains("gzip=babydeer"), "{choices}");
    undo_in(&computer.places, &package).unwrap();
    assert_eq!(
        computer.choices(),
        "[Default Applications]\napplication/x-compressed-tar=roller.desktop\n\
         application/x-cbz=x.desktop\n"
    );
}

#[test]
fn nothing_is_written_without_a_reason() {
    let computer = Computer::new();
    let image = computer.image("home/Apps/BabyDeer.AppImage");
    computer.apply(&image, &["zip"]);
    // A file that is written again is another one with the same name.
    let numbers = || -> Vec<u64> {
        let files = computer.home().into_keys();
        files
            .map(|path| fs::metadata(path).unwrap().ino())
            .collect()
    };
    let before = numbers();
    let options = Options {
        presets: vec!["For mail".to_owned()],
        ..Options::default()
    };
    assert!(refresh_in(&computer.places, &image, &options).unwrap());
    assert_eq!(numbers(), before);
}

#[test]
fn a_failure_does_not_stop_the_rest() {
    let computer = Computer::new();
    let image = computer.image("home/Apps/BabyDeer.AppImage");
    // Folders where files should be, and a file Thunar cannot read either.
    computer.write("home/.config/mimeapps.list/x", "");
    computer.write("home/.config/Thunar/uca.xml", "half a fi");
    let mine = format!("home/.local/share/nemo/actions/{APP_ID}.nemo_action/x");
    computer.write(&mine, "");
    let before = computer.home();

    let wanted = change(&["zip"]);
    let results = apply_in(&computer.places, &image, &wanted, &Options::default());
    let results: Vec<bool> = results.iter().map(|(_, result)| result.is_ok()).collect();
    assert_eq!(results, [false, false, true]);
    let scripts = |name: &str| computer.path(name).read_dir().map_or(0, Iterator::count);
    assert_eq!(scripts("home/.config/caja/scripts/Baby Deer"), 3);

    // A file manager that was not there before.
    let caja = computer.path("home/.config/caja");
    fs::remove_dir_all(&caja).unwrap();
    refresh_in(&computer.places, &image, &Options::default()).unwrap_err();
    assert_eq!(scripts("home/.config/caja/scripts/Baby Deer"), 3);

    undo_in(&computer.places, &image).unwrap_err();
    assert_eq!(computer.home(), before);
}

#[test]
fn text_in_another_encoding_stays() {
    let computer = Computer::new();
    let image = computer.image("home/Apps/BabyDeer.AppImage");
    // "My settings" in EUC-KR.
    let before = b"# \xb3\xbb \xbc\xb3\xc1\xa4\n[Default Applications]\nx/y=z.desktop\n";
    let list = computer.write("home/.config/mimeapps.list", "");
    fs::write(&list, before).unwrap();
    let state = computer.apply(&image, &["zip"]);
    assert_eq!(ours(&state), ["zip"]);
    undo_in(&computer.places, &image).unwrap();
    assert_eq!(fs::read(&list).unwrap(), before);
}

/// `pipx` and others put relative links into the same folder.
#[test]
fn a_command_of_somebody_else_stays() {
    let computer = Computer::new();
    let image = computer.image("home/Apps/BabyDeer.AppImage");
    computer.write("home/venvs/babydeer/bin/babydeer", "#!python");
    let link = computer.path("home/.local/bin/babydeer");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let target = Path::new("../../venvs/babydeer/bin/babydeer");
    symlink(target, &link).unwrap();
    let options = Options::default();

    assert!(!refresh_in(&computer.places, &image, &options).unwrap());
    let mut wanted = change(&[]);
    let results = apply_in(&computer.places, &image, &wanted, &options);
    assert!(matches!(results.last(), Some((Part::CommandLine, Err(_)))));
    wanted.command_line = false;
    apply_in(&computer.places, &image, &wanted, &options);
    undo_in(&computer.places, &image).unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), target);
}

#[test]
fn only_what_desktops_follow_counts() {
    let mut computer = Computer::new();
    computer.places.desktops = vec!["xfce".to_owned()];
    let package = computer.install_package();
    let current = |computer: &Computer, id: &str| {
        let state = state_in(&computer.places, &package);
        let found = state.associations.into_iter().find(|a| a.id == id).unwrap();
        (found.ours, found.current)
    };
    assert_eq!(current(&computer, "rar"), (true, None));
    // Lists for one desktop can only choose a program, not add or remove any.
    computer.write(
        "home/.config/xfce-mimeapps.list",
        "[Added Associations]\napplication/zip=babydeer.desktop\n\
         [Removed Associations]\napplication/vnd.rar=babydeer.desktop\n\
         application/zip=roller.desktop\n",
    );
    let roller = Some("The roller".to_owned());
    assert_eq!(current(&computer, "rar"), (true, None));
    assert_eq!(current(&computer, "zip"), (false, roller.clone()));
    // If none of its programs is installed, the next list counts.
    computer.write(
        "home/.config/mimeapps.list",
        "[Default Applications]\napplication/zip=babydeer.desktop\n",
    );
    for (first, expected) in [
        ("roller.desktop", (false, roller.clone())),
        ("gone.desktop", (true, None)),
    ] {
        computer.write(
            "home/.config/xfce-mimeapps.list",
            &format!("[Default Applications]\napplication/zip={first}\n"),
        );
        assert_eq!(current(&computer, "zip"), expected);
    }
    // An entry of the user takes the place of the one with the same name.
    fs::remove_dir_all(computer.path("home/.config")).unwrap();
    assert_eq!(current(&computer, "zip"), (false, roller));
    computer.write(
        "home/.local/share/applications/roller.desktop",
        "[Desktop Entry]\nName=Without types\nExec=roller\n",
    );
    assert_eq!(current(&computer, "zip"), (true, None));
}
