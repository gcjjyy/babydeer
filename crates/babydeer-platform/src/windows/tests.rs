//! Whole changes in a registry that is only in memory. The real one is used by
//! `tests/system`.

use std::collections::BTreeSet;

use super::{
    registry::{Value, memory::Memory},
    *,
};
use crate::{MenuAction, MenuItem, Texts};

const ENVIRONMENT: &str = "Environment";

/// What an administrator has registered, and what the user had before.
fn computer() -> Memory {
    let mut registry = Memory::default();
    registry.machine.insert("zip", "CompressedFolder");
    registry.machine.insert("7z", "7-Zip.7z");
    registry.common_search_path = r"C:\Windows;C:\Windows\System32".to_owned();
    registry
        .set_text(r"Software\Classes\.rar", "", "WinRAR")
        .unwrap();
    registry
        .set_text(r"Software\Classes\.rar", "PerceivedType", "x")
        .unwrap();
    registry
        .set_text(r"Software\Classes\WinRAR", "", "WinRAR archive")
        .unwrap();
    registry
        .set_text(r"Software\Classes\CLSID\{1}\LocalServer32", "", "other.exe")
        .unwrap();
    registry
        .set_text(r"Software\Classes\*\shell\Other", "MUIVerb", "Other")
        .unwrap();
    let path = Value::Expandable(r"%HOME%\go\bin".to_owned());
    registry.set_value(ENVIRONMENT, "Path", path).unwrap();
    registry
}

fn programs(folder: &str) -> Programs {
    // The names stay together on systems with another separator.
    Programs {
        gui: Some(format!(r"{folder}\babydeer-gui.exe").into()),
        cli: Some(format!(r"{folder}\bin/babydeer.exe").into()),
    }
}

fn change(types: &[&str]) -> SystemChange {
    let actions = [
        MenuAction::Compress,
        MenuAction::Open,
        MenuAction::ExtractHere,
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

fn apply(registry: &Memory, programs: &Programs, types: &[&str]) -> SystemState {
    let options = Options {
        presets: vec!["For mail".to_owned()],
        ..Options::default()
    };
    for (part, result) in apply_in(registry, programs, &change(types), &options) {
        assert!(result.is_ok(), "{part:?}: {result:?}");
    }
    state_in(registry, programs)
}

fn ours(state: &SystemState) -> Vec<&str> {
    let ours = state.associations.iter().filter(|a| a.ours);
    ours.map(|a| a.id.as_str()).collect()
}

#[test]
fn the_registry_is_the_same_afterwards() {
    let registry = computer();
    let programs = programs(r"C:\Users\mina\BabyDeer");
    let (before, keys) = (registry.content(), registry.key_names());
    let state = state_in(&registry, &programs);
    assert_eq!(ours(&state), Vec::<&str>::new());
    assert!(!state.menu.installed && !state.command_line.installed);
    let rar = state.associations.iter().find(|a| a.id == "rar").unwrap();
    assert_eq!(rar.current.as_deref(), Some("Program of WinRAR"));

    let state = apply(&registry, &programs, &["zip", "rar", "egg", "gz"]);
    assert_eq!(ours(&state), ["zip", "rar", "egg", "gz"]);
    assert!(state.menu.installed && state.command_line.installed && !state.needs_confirmation);
    let first: Vec<MenuAction> = state.menu.items.iter().map(|i| i.id).take(2).collect();
    assert_eq!(first, [MenuAction::Open, MenuAction::ExtractHere]);

    // Explorer looks at everything again after each change.
    let changes = registry.changes.get();
    apply(&registry, &programs, &["zip", "rar", "egg", "gz"]);
    assert_eq!(registry.changes.get(), changes);

    let state = apply(&registry, &programs, &["egg"]);
    assert_eq!(ours(&state), ["egg"]);
    assert_eq!(registry.class_of("rar").as_deref(), Some("WinRAR"));
    assert_eq!(
        registry.class_of("zip").as_deref(),
        Some("CompressedFolder")
    );

    undo_in(&registry).unwrap();
    assert_eq!(registry.content(), before);
    assert_eq!(registry.key_names(), keys);
}

#[test]
fn the_choice_of_the_user_counts() {
    let mut registry = computer();
    registry.chosen.insert("zip", "CompressedFolder");
    let programs = programs(r"C:\T");
    let state = apply(&registry, &programs, &["zip", "egg"]);
    assert_eq!(ours(&state), ["egg"]);
    assert!(state.needs_confirmation);
    // After a click in the settings of Windows.
    registry.chosen.insert("zip", "BabyDeer.zip.1");
    registry.chosen.insert("zipx", "BabyDeer.zipx.1");
    let state = state_in(&registry, &programs);
    assert_eq!(ours(&state), ["zip", "egg"]);
    assert!(!state.needs_confirmation);
    // Somebody else opens it if ours is gone.
    undo_in(&registry).unwrap();
    assert_eq!(
        registry.class_of("zip").as_deref(),
        Some("CompressedFolder")
    );
}

#[test]
fn an_older_version_leaves_nothing() {
    let registry = computer();
    let before = registry.content();
    let programs = programs(r"C:\T");
    apply(&registry, &programs, &["zip"]);
    for (key, name, text) in [
        (r"Software\Classes\.old", "", "BabyDeer.old.1"),
        (
            r"Software\Classes\.old\OpenWithProgids",
            "BabyDeer.old.1",
            "",
        ),
        (
            r"Software\Classes\BabyDeer.old.1\shell\open\command",
            "",
            "x",
        ),
        (r"Software\BabyDeer\Integration\Previous", ".old", "WinRAR"),
        (
            r"Software\Classes\BabyDeer.Menu.Old\shell\a",
            "MUIVerb",
            "x",
        ),
        (
            r"Software\Classes\SystemFileAssociations\.old\shell\BabyDeer",
            "MUIVerb",
            "x",
        ),
        (
            r"Software\Classes\CLSID\{2}\LocalServer32",
            "",
            r"C:\BabyDeer\a.exe --shell-verb old",
        ),
        (r"Software\BabyDeer\Integration", "Something", "x"),
    ] {
        registry.set_text(key, name, text).unwrap();
    }
    apply(&registry, &programs, &["zip"]);
    // It is given back to the program that had it before.
    assert_eq!(registry.class_of("old").as_deref(), Some("WinRAR"));
    undo_in(&registry).unwrap();
    registry.remove_key(r"Software\Classes\.old").unwrap();
    assert_eq!(registry.content(), before);
}

/// The computer can be switched off after any change, and Windows can refuse a single
/// one. A second attempt has to find what is left, and what was there before.
#[test]
fn undo_can_be_repeated() {
    let programs = programs(r"C:\T");
    let options = Options {
        presets: vec!["For mail".to_owned()],
        ..Options::default()
    };
    let mut wanted = change(&["zip", "rar", "egg"]);
    // With the menu there are hundreds of changes, and most of them are alike.
    for (has_menu, important) in [(false, usize::MAX), (true, 60)] {
        wanted.menu.installed = has_menu;
        for first in (0..).filter(|first| *first < important || first % 47 == 0) {
            let (off, refused) = (first..usize::MAX, first..first + 1);
            let mut unfinished = 0;
            for (during_undo, changes) in [(false, off.clone()), (true, off), (true, refused)] {
                let registry = computer();
                let before = registry.content();
                registry
                    .refused
                    .replace(if during_undo { 0..0 } else { changes.clone() });
                apply_in(&registry, &programs, &wanted, &options);
                if during_undo {
                    registry.refused.replace(changes.clone());
                    unfinished += usize::from(undo_in(&registry).is_err());
                }
                registry.refused.replace(0..0);
                undo_in(&registry).unwrap();
                assert_eq!(
                    registry.content(),
                    before,
                    "undo: {during_undo}, {changes:?}"
                );
            }
            if unfinished == 0 {
                break;
            }
        }
    }
}

/// The app can be closed while it writes its entries again after an update, here to
/// another folder.
#[test]
fn an_interruption_loses_nothing() {
    let (old, programs) = (programs(r"C:\Old"), programs(r"C:\T"));
    let before = Options {
        presets: vec!["For mail".to_owned()],
        ..Options::default()
    };
    let after = Options {
        texts: Texts::from_lookup(|key| (key == "program").then(|| "아기사슴".to_owned())),
        ..Options::default()
    };
    // The registry after a number of changes, and how many there were.
    let refresh = |limit: usize| {
        let registry = computer();
        apply_in(&registry, &old, &change(&["egg"]), &before);
        registry.changes.set(0);
        registry.refused.replace(limit..usize::MAX);
        let is_complete = refresh_in(&registry, &programs, &after).is_ok();
        registry.refused.replace(0..0);
        assert_eq!(is_complete, limit == usize::MAX);
        let changes = registry.changes.get();
        (registry, changes)
    };
    let content = |registry: &Memory| {
        // An empty class could belong to anybody, and nothing refers to it.
        let mut keys = registry.key_names();
        keys.retain(|key| !key.contains("clsid"));
        (registry.content(), keys)
    };
    let (complete, changes) = refresh(usize::MAX);
    let state = state_in(&complete, &programs);
    assert_eq!(ours(&state), ["egg"]);
    assert!(state.menu.installed && state.command_line.installed);
    // Most changes are for the menu and alike.
    let limits = 0..changes;
    for limit in limits.filter(|n| *n < 40 || n + 20 > changes || n % 7 == 0) {
        let (registry, _) = refresh(limit);
        refresh_in(&registry, &programs, &after).unwrap();
        assert!(content(&registry) == content(&complete), "refresh, {limit}");
        let (registry, _) = refresh(limit);
        undo_in(&registry).unwrap();
        assert!(registry.content() == computer().content(), "undo, {limit}");
    }
}

/// Windows ignores case, and people make such entries by hand.
#[test]
fn an_entry_of_somebody_else_stays() {
    let programs = programs(r"C:\T");
    for (key, name, text) in [
        (r"*\shell\babydeer\command", "", "mine.exe \"%1\""),
        (r"*\shell\babydeer", "ExtendedSubCommandsKey", "Mine"),
    ] {
        let registry = computer();
        let set = |key: &str, name, text| {
            let key = format!(r"Software\Classes\{key}");
            registry.set_text(&key, name, text).unwrap();
        };
        set(r"*\shell\babydeer", "MUIVerb", "Look into it");
        set(key, name, text);
        let before = registry.content();
        let results = apply_in(&registry, &programs, &change(&["egg"]), &Options::default());
        let failed: Vec<Part> = results
            .into_iter()
            .filter_map(|(part, result)| result.is_err().then_some(part))
            .collect();
        assert_eq!(failed, [Part::Menu], "{name}");
        undo_in(&registry).unwrap();
        assert_eq!(registry.content(), before);
    }
}

#[test]
fn a_moved_program_is_noticed_and_repaired() {
    let registry = computer();
    let folder = tempfile::tempdir().unwrap();
    let old = folder.path().join("old");
    let new = programs(r"C:\new");
    let old = Programs {
        gui: Some(old.join("babydeer-gui.exe")),
        cli: Some(old.join("bin/babydeer.exe")),
    };
    std::fs::create_dir_all(folder.path().join("old/bin")).unwrap();
    for program in [&old.gui, &old.cli] {
        std::fs::write(program.as_ref().unwrap(), "").unwrap();
    }
    apply(&registry, &old, &["zip", "egg", "rar"]);
    assert!(
        !refresh_in(&registry, &new, &Options::default()).unwrap(),
        "both are there"
    );
    assert!(state_in(&registry, &old).menu.installed);

    std::fs::remove_dir_all(folder.path().join("old")).unwrap();
    // Meanwhile another program has taken one of the types.
    registry
        .set_text(r"Software\Classes\.rar", "", "WinRAR")
        .unwrap();
    let state = state_in(&registry, &new);
    assert_eq!((ours(&state), state.menu.installed), (vec![], false));
    assert!(!state.needs_confirmation, "this is about the other one");
    let options = Options {
        extract_presets: vec!["For friends".to_owned()],
        texts: Texts::from_lookup(|key| (key == "archive").then(|| "{name} 압축 파일".to_owned())),
        presets: vec!["For friends".to_owned()],
    };
    assert!(refresh_in(&registry, &new, &options).unwrap());
    let state = state_in(&registry, &new);
    assert_eq!(ours(&state), ["zip", "egg"]);
    assert!(state.needs_confirmation, "for the type that was taken");
    assert!(state.menu.installed && state.command_line.installed);
    let name = registry.text(r"Software\Classes\BabyDeer.egg.1", "");
    assert_eq!(name.as_deref(), Some("EGG 압축 파일"));
    let servers = registry.keys(r"Software\Classes\CLSID");
    let lines = servers
        .iter()
        .filter_map(|id| registry.text(&format!(r"Software\Classes\CLSID\{id}\LocalServer32"), ""));
    let mut presets: Vec<String> = lines.filter(|line| line.contains("preset")).collect();
    presets.sort();
    assert_eq!(
        presets,
        [
            r#""C:\new\babydeer-gui.exe" --shell-verb compress-preset "For friends""#,
            r#""C:\new\babydeer-gui.exe" --shell-verb extract-preset "For friends""#,
        ]
    );
    let changes = registry.changes.get();
    assert!(refresh_in(&registry, &new, &options).unwrap());
    assert_eq!(registry.changes.get(), changes, "nothing is new");
    undo_in(&registry).unwrap();
    assert!(!refresh_in(&registry, &new, &options).unwrap());
}

#[test]
fn no_submenu_stays_without_entries() {
    let registry = computer();
    let before = registry.content();
    let programs = programs(r"C:\T");
    let options = Options {
        presets: vec!["For mail".to_owned()],
        ..Options::default()
    };
    let only_the_preset = SystemChange {
        menu: Menu {
            installed: true,
            items: Vec::new(),
        },
        ..SystemChange::default()
    };
    apply_in(&registry, &programs, &only_the_preset, &options);
    assert!(state_in(&registry, &programs).menu.installed);
    // The user deletes the preset.
    refresh_in(&registry, &programs, &Options::default()).unwrap();
    assert_eq!(registry.content(), before);
}

#[test]
fn the_search_path_keeps_its_other_folders() {
    let paths = |registry: &Memory| registry.value(ENVIRONMENT, "Path").unwrap();
    let programs = programs(r"C:\T");
    let cli = programs.cli.as_deref().unwrap();
    let text = |text: &str| Value::Text(text.to_owned());
    let expandable = |text: &str| Value::Expandable(text.to_owned());
    for (before, after) in [
        (None, text(r"C:\T\bin")),
        (Some(text(r"C:\a;;C:\b")), text(r"C:\a;;C:\b;C:\T\bin")),
        // The value of a new account ends like this.
        (
            Some(expandable(r"%HOME%\apps;")),
            expandable(r"%HOME%\apps;C:\T\bin;"),
        ),
    ] {
        let registry = Memory::default();
        if let Some(before) = &before {
            registry
                .set_value(ENVIRONMENT, "Path", before.clone())
                .unwrap();
        }
        search_path::install(&registry, cli).unwrap();
        assert_eq!(paths(&registry), Some(after));
        search_path::remove(&registry).unwrap();
        assert_eq!(paths(&registry), before);
    }
    // Somebody else has added the folder already, in another way of writing it.
    let registry = Memory::default();
    let own = Value::Expandable("\"%HOME%\\Bin\\\"".to_owned());
    registry
        .set_value(ENVIRONMENT, "Path", own.clone())
        .unwrap();
    let cli = Path::new(r"C:\Users\mina\bin/babydeer.exe");
    search_path::install(&registry, cli).unwrap();
    search_path::remove(&registry).unwrap();
    assert_eq!(paths(&registry), Some(own));
    // Something is there, but nobody knows what.
    registry
        .set_value(ENVIRONMENT, "Path", Value::Number(1))
        .unwrap();
    assert!(search_path::install(&registry, Path::new(r"C:\x/babydeer.exe")).is_err());
    assert_eq!(paths(&registry), Some(Value::Number(1)));
}

#[test]
fn the_command_needs_a_folder_of_its_own() {
    let folder = tempfile::tempdir().unwrap();
    let cli = folder.path().join("babydeer.exe");
    for name in ["babydeer.exe", "LICENSE.txt"] {
        std::fs::write(folder.path().join(name), "").unwrap();
    }
    let registry = Memory::default();
    search_path::install(&registry, &cli).unwrap();
    search_path::remove(&registry).unwrap();
    std::fs::write(folder.path().join("Setup.EXE"), "").unwrap();
    assert!(search_path::install(&registry, &cli).is_err());
    assert_eq!(registry.content(), []);
}

#[test]
fn a_percent_sign_cannot_be_written_into_a_command() {
    let registry = computer();
    let before = registry.content();
    let programs = Programs {
        gui: Some(r"C:\100% free\babydeer-gui.exe".into()),
        cli: None,
    };
    let change = SystemChange {
        associations: vec!["zip".to_owned()],
        ..SystemChange::default()
    };
    let results = apply_in(&registry, &programs, &change, &Options::default());
    assert!(matches!(
        &results[..],
        [(Part::Associations, Err(_)), (_, Ok(())), (_, Ok(()))]
    ));
    assert_eq!(registry.content(), before);
}

#[test]
fn many_types_have_a_menu() {
    let registry = computer();
    apply(&registry, &programs(r"C:\T"), &["zip"]);
    let types = registry.keys(r"Software\Classes\SystemFileAssociations");
    let types: BTreeSet<&str> = types.iter().map(String::as_str).collect();
    assert!(
        [".zip", ".rpm", ".jar", ".exe", ".tgz"]
            .iter()
            .all(|t| types.contains(t))
    );
    assert!(
        !types.contains(".tar.gz"),
        "Windows only looks at the last extension"
    );
    let entries = registry.keys(r"Software\Classes\BabyDeer.Menu.Archive\shell");
    assert_eq!(
        entries,
        [
            "01.open",
            "02.extract-here",
            "03.compress",
            "04.compress-preset"
        ]
    );
    let entries = registry.keys(r"Software\Classes\BabyDeer.Menu.File\shell");
    assert_eq!(entries, ["01.compress", "02.compress-preset"]);
}

#[test]
fn command_lines_are_understood() {
    let line = command_line(
        Path::new(r"C:\a b\t.exe"),
        &["x", "", r#"a "b\" \"#, r"c\d", r"e \"],
    );
    assert_eq!(line, r#""C:\a b\t.exe" x "" "a \"b\\\" \\" c\d "e \\""#);
    assert_eq!(program_of(&line), Some(r"C:\a b\t.exe".into()));
    assert_eq!(program_of("a.exe /x"), Some("a.exe".into()));
    assert_eq!(program_of(""), None);
}

#[test]
fn preview_only_follows_our_own_registered_file_types() {
    let registry = computer();
    let programs = Programs {
        cli: None,
        gui: Some(PathBuf::from("installed/babydeer-gui.exe")),
    };
    let server = r"Software\Classes\CLSID\{c413129f-b980-4785-bcdc-73411f8903b9}\InprocServer32";
    let handler = r"Software\Classes\BabyDeer.zip.1\ShellEx\{8895b1c6-b41f-4c1c-a562-0d564250836f}";
    let dll = programs
        .gui
        .as_ref()
        .unwrap()
        .with_file_name("BabyDeerExplorer.dll");
    let gui = programs.gui.as_ref().unwrap();
    let register =
        || associations::apply(&registry, gui, &["zip".to_owned()], &Texts::default()).unwrap();
    register();
    assert_eq!(registry.text(handler, ""), None);
    registry
        .set_text(server, "", &dll.to_string_lossy())
        .unwrap();
    register();
    assert_eq!(
        registry.text(handler, "").as_deref(),
        Some("{c413129f-b980-4785-bcdc-73411f8903b9}")
    );
    registry
        .set_text(server, "", "another-installation.dll")
        .unwrap();
    register();
    assert_eq!(registry.text(handler, ""), None);
}

#[test]
fn installed_explorer_replaces_old_submenus_and_keeps_the_users_choices() {
    let registry = computer();
    let programs = programs("installed");
    let gui = programs.gui.as_ref().unwrap();
    let class = "{e132b35e-166c-4e42-bdac-e5abc35c428e}";
    let server = format!(r"Software\Classes\CLSID\{class}\InprocServer32");
    let dll = gui.with_file_name("BabyDeerExplorer.dll");
    let before = registry.content();
    let options = Options {
        presets: vec!["For mail".into()],
        ..Options::default()
    };
    let previous = apply(&registry, &programs, &[]);
    registry
        .set_text(&server, "", &dll.to_string_lossy())
        .unwrap();
    refresh_in(&registry, &programs, &options).unwrap();
    for place in ["*", "Directory"] {
        let key = format!(r"Software\Classes\{place}\shellex\ContextMenuHandlers\BabyDeer");
        assert_eq!(registry.text(&key, "").as_deref(), Some(class));
    }
    for place in ["*", "Directory", r"SystemFileAssociations\.zip"] {
        let key = format!(r"Software\Classes\{place}\shell\BabyDeer");
        assert!(registry.values(&key).is_empty());
    }
    assert_eq!(state_in(&registry, &programs).menu, previous.menu);
    let changes = registry.changes.get();
    refresh_in(&registry, &programs, &options).unwrap();
    assert_eq!(registry.changes.get(), changes);
    // Uninstall removes the DLL registration before asking the CLI to undo setup.
    registry
        .remove_key(&format!(r"Software\Classes\CLSID\{class}"))
        .unwrap();
    undo_in(&registry).unwrap();
    assert_eq!(registry.content(), before);
}

#[test]
fn explorer_only_changes_its_own_handler_registration() {
    let registry = computer();
    let programs = programs("installed");
    let gui = programs.gui.as_ref().unwrap();
    let server = r"Software\Classes\CLSID\{e132b35e-166c-4e42-bdac-e5abc35c428e}\InprocServer32";
    let dll = gui.with_file_name("BabyDeerExplorer.dll");
    registry
        .set_text(server, "", &dll.to_string_lossy())
        .unwrap();
    let key = r"Software\Classes\*\shellex\ContextMenuHandlers\BabyDeer";
    registry.set_text(key, "", "Other").unwrap();
    let before = registry.content();
    let enable = || set_menu(&registry, gui, &Menu::recommended(), &Options::default());
    assert!(enable().is_err());
    menu::remove(&registry).unwrap();
    assert_eq!(registry.content(), before);

    registry.remove_key(key).unwrap();
    enable().unwrap();
    registry.set_text(key, "UserSetting", "keep").unwrap();
    enable().unwrap();
    menu::remove(&registry).unwrap();
    assert_eq!(registry.text(key, ""), None);
    assert_eq!(registry.text(key, "UserSetting").as_deref(), Some("keep"));
}
