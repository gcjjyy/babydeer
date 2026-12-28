//! Read the registrations made in babydeer-platform/src/windows/menu.rs. This keeps
//! the installed language, order, presets and file types in one place. Do not
//! execute command lines from the registry. Use the existing COM servers.

use std::path::Path;

#[derive(Clone, Debug)]
pub struct Verb {
    pub title: String,
    pub class: String,
    pub separator: bool,
}

#[derive(Default)]
pub struct Menu {
    pub title: String,
    pub icon: String,
    pub verbs: Vec<Verb>,
}

pub fn read(
    path: &Path,
    value: impl Fn(&str, &str) -> Option<String>,
    keys: impl Fn(&str) -> Vec<String>,
) -> Option<Menu> {
    let root = |place: &str| {
        let root = format!(r"Software\Classes\{place}\shell\BabyDeer");
        let class = value(&root, "ExtendedSubCommandsKey")?;
        matches!(
            class.as_str(),
            "BabyDeer.Menu.File" | "BabyDeer.Menu.Archive"
        )
        .then_some((root, class))
    };
    let extension = path.extension().and_then(|s| s.to_str());
    let (root, class) = extension
        .and_then(|ext| root(&format!(r"SystemFileAssociations\.{ext}")))
        .or_else(|| root("*"))?;
    let menu = format!(r"Software\Classes\{class}\shell");
    let title = value(&root, "MUIVerb")?;
    let icon = value(&root, "Icon")?;
    let program = icon.strip_suffix(",0")?;
    let mut entries = keys(&menu);
    entries.sort();
    let verbs = entries
        .into_iter()
        .filter_map(|key| {
            let key = format!(r"{menu}\{key}");
            let title = value(&key, "MUIVerb")?;
            let id = value(&format!(r"{key}\command"), "DelegateExecute")?;
            let class = id.strip_prefix('{')?.strip_suffix('}')?;
            if class.len() != 36 || !class.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                return None;
            }
            let line = value(&format!(r"Software\Classes\CLSID\{id}\LocalServer32"), "")?;
            if !line.starts_with(&format!("\"{program}\" --shell-verb ")) {
                return None;
            }
            Some(Verb {
                title,
                class: class.to_owned(),
                separator: value(&key, "CommandFlags").as_deref() == Some("32"),
            })
        })
        .collect::<Vec<_>>();
    (!verbs.is_empty()).then_some(Menu { title, icon, verbs })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn only_the_installed_commands_in_order_for_the_selected_type() {
        let mut values = BTreeMap::new();
        let gui = r"C:\갤러리\BabyDeer\babydeer-gui.exe";
        for (place, class, number, label, id) in [
            (
                r"SystemFileAssociations\.egg",
                "Archive",
                2,
                "Extract to…",
                "extract-to",
            ),
            (r"SystemFileAssociations\.egg", "Archive", 1, "Open", "open"),
            ("*", "File", 3, "Compress", "compress"),
        ] {
            let root = format!(r"Software\Classes\{place}\shell\BabyDeer");
            let class = format!("BabyDeer.Menu.{class}");
            let item = format!(r"Software\Classes\{class}\shell\{number:02}");
            let server = format!("{{05c5a6c4-6ba2-4467-96a1-507bc828651{number}}}");
            values.insert((root.clone(), "ExtendedSubCommandsKey"), class);
            values.insert((root.clone(), "MUIVerb"), "아기사슴".to_owned());
            values.insert((root, "Icon"), format!("{gui},0"));
            values.insert((item.clone(), "MUIVerb"), label.to_owned());
            values.insert(
                (format!(r"{item}\command"), "DelegateExecute"),
                server.clone(),
            );
            values.insert(
                (
                    format!(r"Software\Classes\CLSID\{server}\LocalServer32"),
                    "",
                ),
                format!("\"{gui}\" --shell-verb {id}"),
            );
        }
        let labels = |path: &str| {
            read(
                Path::new(path),
                |key, name| values.get(&(key.to_owned(), name)).cloned(),
                |_| vec!["03".into(), "02".into(), "01".into()],
            )
            .map(|menu| {
                assert_eq!(menu.title, "아기사슴");
                assert_eq!(menu.icon, format!("{gui},0"));
                menu.verbs
                    .into_iter()
                    .map(|verb| {
                        assert_eq!(verb.class.len(), 36);
                        assert!(!verb.separator);
                        verb.title
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
        };
        assert_eq!(labels("a.egg"), ["Open", "Extract to…"]);
        assert_eq!(labels("b.jpg"), ["Compress"]);
        assert_eq!(labels("folder"), ["Compress"]);
        assert!(read(Path::new("a.egg"), |_, _| None, |_| Vec::new()).is_none());
    }
}
