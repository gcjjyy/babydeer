//! Compares the registry before and after, and starts the programs through the
//! functions that Explorer uses.
//!
//! Developers with another system can run the test in Wine, with the value `wine`
//! for the variable. This leaves out the right-click menu, because Wine has neither
//! submenus nor the interfaces for the selected files.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use babydeer_platform::{refresh, state, undo};
use windows::{
    Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
        UI::{
            Shell::{
                BHID_SFUIObject, CMF_NORMAL, CMINVOKECOMMANDINFO, Common::ITEMIDLIST, IContextMenu,
                IContextMenu3, SEE_MASK_NOASYNC, SHCreateShellItemArrayFromIDLists,
                SHParseDisplayName, ShellExecuteW,
            },
            WindowsAndMessaging::{
                CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemID, GetMenuStringW,
                GetSubMenu, HMENU, MF_BYPOSITION, SW_SHOWNORMAL, WM_INITMENUPOPUP,
            },
        },
    },
    core::{HSTRING, Interface as _, PCSTR, PCWSTR},
};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use crate::{Options, Programs, apply, install, ours, output, started_with};

const TYPES: [&str; 8] = ["zip", "7z", "egg", "gz", "zst", "001", "ace", "lz4"];
const CLASSES: &str = r"Software\Classes";
const ENVIRONMENT: &str = "Environment";

pub fn run() {
    let is_wine = env::var_os("BABYDEER_SYSTEM_TESTS").is_some_and(|value| value == "wine");
    // SAFETY: the first call on this thread, whose end is the end of the program.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
    let folder = tempfile::tempdir().unwrap();
    // The path that Windows itself uses, without short names such as `RUNNER~1`.
    let folder = folder.path().canonicalize().unwrap();
    let folder = PathBuf::from(folder.to_str().unwrap().trim_start_matches(r"\\?\"));
    let programs = install(&folder.join("my & apps 앱"));
    settings_of_the_user();
    let before = registry();
    let current = current(&programs);

    apply(&programs, &TYPES);
    let once = registry();
    check_types(&programs, &folder, is_wine);
    check_command(&programs);
    if !is_wine {
        check_menu(&programs, &folder, false);
        // COM can cache the local server's path. Test the upgrade in place
        // before moving either executable.
        if let Some(dll) = env::var_os("BABYDEER_EXPLORER_DLL") {
            check_dll(&programs, &folder, Path::new(&dll));
        }
    }
    apply(&programs, &TYPES);
    assert_same(&registry(), &once);

    apply(&programs, &["egg"]);
    if !is_wine {
        let fewer = state(&programs).unwrap();
        assert_eq!(ours(&fewer), ["egg"]);
        let types = fewer.associations.iter().filter(|a| !a.ours);
        for a in types {
            assert_eq!(a.current, current[&a.id], "{}", a.id);
        }
    }

    let moved = Programs {
        gui: Some(folder.join(r"moved\babydeer-gui.exe")),
        cli: Some(folder.join(r"moved\bin\babydeer.exe")),
    };
    fs::rename(folder.join("my & apps 앱"), folder.join("moved")).unwrap();
    assert!(!state(&moved).unwrap().menu.installed);
    assert!(refresh(&moved, &Options::default()).unwrap());
    let repaired = state(&moved).unwrap();
    assert!(repaired.menu.installed && repaired.command_line.installed);
    check_command(&moved);
    if !is_wine {
        assert_eq!(ours(&repaired), ["egg"]);
    }

    undo(&moved).unwrap();
    assert_same(&registry(), &before);
    println!("windows is right");
}

/// Things that must still be there in the end.
fn settings_of_the_user() {
    let set = |key: &str, name: &str, text: &str| {
        CURRENT_USER
            .create(key)
            .unwrap()
            .set_string(name, text)
            .unwrap();
    };
    set(
        r"Software\RegisteredApplications",
        "Other",
        r"Software\Other\Capabilities",
    );
    set(r"Software\Classes\.egg", "", "Other.egg");
    set(
        r"Software\Classes\.egg",
        "Content Type",
        "application/x-egg",
    );
    set(r"Software\Classes\Other.egg", "", "Other");
    set(
        r"Software\Classes\Other.egg\shell\open\command",
        "",
        "other.exe \"%1\"",
    );
    set(r"Software\Classes\*\shell\Other", "", "Other");
    let environment = CURRENT_USER.create(ENVIRONMENT).unwrap();
    environment
        .set_expand_string("Path", r"%USERPROFILE%\bin;C:\Other")
        .unwrap();
}

/// Which program opens each type.
fn current(programs: &Programs) -> BTreeMap<String, Option<String>> {
    let types = state(programs).unwrap().associations.into_iter();
    types.map(|a| (a.id, a.current)).collect()
}

/// Everything Baby Deer could have changed.
fn registry() -> BTreeMap<String, String> {
    fn collect(key: &Key, path: &str, found: &mut BTreeMap<String, String>) {
        found.insert(path.to_owned(), String::new());
        for (name, value) in key.values().unwrap() {
            found.insert(format!("{path} {name:?}"), format!("{value:?}"));
        }
        for name in key.keys().unwrap() {
            // Caches of Explorer.
            if name != "Local Settings" {
                let below = key.open(&name).unwrap();
                collect(&below, &format!(r"{path}\{name}"), found);
            }
        }
    }

    let mut found = BTreeMap::new();
    for path in [
        CLASSES,
        ENVIRONMENT,
        r"Software\RegisteredApplications",
        r"Software\BabyDeer",
    ] {
        if let Ok(key) = CURRENT_USER.open(path) {
            collect(&key, path, &mut found);
        }
    }
    found
}

fn assert_same(found: &BTreeMap<String, String>, expected: &BTreeMap<String, String>) {
    let more = found
        .iter()
        .filter(|(key, value)| expected.get(*key) != Some(value));
    let missing = expected
        .iter()
        .filter(|(key, value)| found.get(*key) != Some(value));
    let differences: Vec<_> = more.chain(missing).collect();
    assert!(differences.is_empty(), "{differences:#?}");
}

fn check_types(programs: &Programs, folder: &Path, is_wine: bool) {
    if is_wine {
        // It does not show the classes of a user together with those of all users.
        let (from, to) = (r"HKCU\Software\Classes", r"HKLM\Software\Classes");
        output("reg", &["copy", from, to, "/s", "/f"]);
    }
    let after = state(programs).unwrap();
    let found = ours(&after);
    // Windows 11 opens some types itself, and there only the user decides: it asks when the
    // next file of such a type is opened.
    let asks = |id: &&str| {
        LOCAL_MACHINE
            .open(format!(r"{CLASSES}\.{id}\OpenWithProgids"))
            .is_ok()
    };
    let refused: Vec<&str> = TYPES.into_iter().filter(|id| !found.contains(id)).collect();
    println!("left to the user: {refused:?}");
    assert!(refused.iter().all(asks), "{refused:?}");
    assert!(found.iter().all(|id| TYPES.contains(id)), "{found:?}");
    assert_eq!(after.needs_confirmation, !refused.is_empty());
    assert!(after.menu.installed && after.command_line.installed);
    for (name, id) in [
        ("a & 100%.zip", "zip"),
        ("압축 b.egg", "egg"),
        ("c.tar.gz", "gz"),
        ("d.7z.001", "001"),
        ("e.ACE", "ace"),
    ] {
        if refused.contains(&id) {
            continue;
        }
        let file = folder.join(name);
        fs::write(&file, "x").unwrap();
        // SAFETY: the path lives until the call returns.
        let result = unsafe {
            let path = HSTRING::from(file.as_path());
            ShellExecuteW(None, PCWSTR::null(), &path, None, None, SW_SHOWNORMAL)
        };
        assert!(result.0 as isize > 32, "{name}: {result:?}");
        assert_eq!(
            started_with(programs.gui.as_ref()),
            format!("{:?}", [&file])
        );
    }
}

/// What a new terminal does.
fn check_command(programs: &Programs) {
    let environment = CURRENT_USER.open(ENVIRONMENT).unwrap();
    let value = environment.get_value("Path").unwrap();
    assert_eq!(value.ty(), windows_registry::Type::ExpandString);
    let paths = String::try_from(value).unwrap();
    let others = paths.strip_prefix(r"%USERPROFILE%\bin;C:\Other;").unwrap();
    let system = env::var("SystemRoot").unwrap();
    let status = Command::new(format!(r"{system}\System32\cmd.exe"))
        .args(["/c", "babydeer", "list", "a b.zip"])
        .env("PATH", format!(r"{system}\System32;{others}"))
        .status();
    assert!(status.unwrap().success());
    assert_eq!(
        started_with(programs.cli.as_ref()),
        r#"["list", "a b.zip"]"#
    );
}

/// Simulate the installer's registration and upgrade the existing menu.
fn check_dll(programs: &Programs, folder: &Path, source: &Path) {
    let dll = programs
        .gui
        .as_ref()
        .unwrap()
        .with_file_name("BabyDeerExplorer.dll");
    fs::copy(source, &dll).unwrap();
    let class = r"Software\Classes\CLSID\{e132b35e-166c-4e42-bdac-e5abc35c428e}";
    assert!(CURRENT_USER.open(class).is_err());
    let key = CURRENT_USER
        .create(format!(r"{class}\InprocServer32"))
        .unwrap();
    key.set_string("", dll.to_str().unwrap()).unwrap();
    key.set_string("ThreadingModel", "Apartment").unwrap();
    drop(key);
    apply(programs, &TYPES);
    check_menu(programs, folder, true);
    CURRENT_USER.remove_tree(class).unwrap();
}

fn check_menu(programs: &Programs, folder: &Path, dynamic: bool) {
    let file = |name: &str| {
        let path = folder.join(name);
        fs::write(&path, "x").unwrap();
        path
    };
    let directory = folder.join("a folder");
    fs::create_dir_all(&directory).unwrap();
    let mut many: Vec<PathBuf> = (0..40).map(|i| file(&format!("사진 {i}.jpg"))).collect();
    many.push(directory.clone());
    let extract = ("여기에 풀기", "Action(ExtractHere)");
    let compress = ("Compress with Baby Deer…", "Action(Compress)");
    let preset = (
        r#"Compress: 100% "mail" && $HOME's"#,
        r#"Preset("100% \"mail\" & $HOME's")"#,
    );
    let mut cases = vec![
        (vec![file("a.zip")], extract),
        (
            vec![file("smart.zip")],
            ("Smart extract", "Action(ExtractSmart)"),
        ),
        (
            vec![file("folder.zip")],
            ("Extract to…", "Action(ExtractTo)"),
        ),
        (vec![file("a.tgz"), file("b & c.rar")], extract),
        (vec![file("a.rar")], preset),
        (many, compress),
        (vec![directory], compress),
        (vec![file("a.txt")], preset),
    ];
    let multiple = format!(
        "Compress to {}.zip",
        folder.file_name().unwrap().to_string_lossy()
    );
    if dynamic {
        cases.push((
            vec![file("abc.txt")],
            ("Compress to abc.zip", "Action(CompressZip)"),
        ));
        cases.push((
            vec![file("a.zip"), file("b.txt")],
            (&multiple, "Action(CompressZip)"),
        ));
    }
    for (paths, (label, command)) in cases {
        choose(&paths, label, dynamic);
        let line = started_with(programs.gui.as_ref());
        let (found, files) = line.trim_end_matches(']').split_once(" [").unwrap();
        assert_eq!(found, command);
        // Explorer may begin with any of them.
        let files: BTreeSet<&str> = files.split(", ").collect();
        let expected: Vec<String> = paths.iter().map(|path| format!("{path:?}")).collect();
        assert_eq!(files, expected.iter().map(String::as_str).collect());
    }
}

/// Opens the right-click menu for some files, and chooses an entry.
fn choose(paths: &[PathBuf], label: &str, dynamic: bool) {
    const FIRST: u32 = 1;
    let text = |menu: HMENU, i: u32| {
        let mut buffer = [0u16; 256];
        // SAFETY: the menu exists, and the length of the buffer is passed with it.
        let len = unsafe { GetMenuStringW(menu, i, Some(&mut buffer), MF_BYPOSITION) };
        String::from_utf16_lossy(&buffer[..len as usize])
    };
    // SAFETY: COM is ready on this thread. Only results of the previous calls are
    // passed on, in the way Explorer does it.
    unsafe {
        let ids: Vec<*const ITEMIDLIST> = paths
            .iter()
            .map(|path| {
                let mut id = std::ptr::null_mut();
                SHParseDisplayName(&HSTRING::from(path.as_path()), None, &mut id, 0, None).unwrap();
                id.cast_const()
            })
            .collect();
        let items = SHCreateShellItemArrayFromIDLists(&ids).unwrap();
        for id in ids {
            CoTaskMemFree(Some(id.cast()));
        }
        let context: IContextMenu = items.BindToHandler(None, &BHID_SFUIObject).unwrap();
        let menu = CreatePopupMenu().unwrap();
        context
            .QueryContextMenu(menu, 0, FIRST, 0x7fff, CMF_NORMAL)
            .unwrap();
        let entries = 0..GetMenuItemCount(Some(menu)) as u32;
        let texts: Vec<String> = entries.map(|i| text(menu, i)).collect();
        let ours = texts.iter().position(|text| text == "Baby Deer");
        let submenu = if dynamic {
            assert!(ours.is_none(), "old submenu still present: {texts:?}");
            menu
        } else {
            let ours = ours.unwrap_or_else(|| panic!("no submenu for {paths:?}: {texts:?}"));
            let submenu = GetSubMenu(menu, ours as i32);
            assert!(!submenu.is_invalid());
            // Submenus are filled when they are opened.
            let (with, position) = (WPARAM(submenu.0 as usize), LPARAM(ours as isize));
            let context3: IContextMenu3 = context.cast().unwrap();
            // The result is the one of the last extension that was asked.
            let _ = context3.HandleMenuMsg2(WM_INITMENUPOPUP, with, position, None);

            submenu
        };
        let entries = 0..GetMenuItemCount(Some(submenu)) as u32;
        let texts: Vec<String> = entries.map(|i| text(submenu, i)).collect();
        let entry = texts.iter().position(|text| text == label);
        let entry = entry.unwrap_or_else(|| panic!("no entry {label} in {texts:?}"));
        let id = GetMenuItemID(submenu, entry as i32) - FIRST;
        let info = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            fMask: SEE_MASK_NOASYNC,
            lpVerb: PCSTR(id as usize as *const u8),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        context.InvokeCommand(&info).unwrap();
        DestroyMenu(menu).unwrap();
    }
}
