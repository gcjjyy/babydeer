//! Both Explorer menus read the registrations made in babydeer-platform/src/windows/menu.rs.
//! Never execute registry command lines. Only invoke the matching COM servers.

use std::path::PathBuf;

use babydeer_core::display::visible;

const ROOT: &str = r"Software\Classes\BabyDeer.Menu.Archive";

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
    count: u32,
    item: impl Fn(u32) -> Option<(PathBuf, bool)>,
    value: impl Fn(&str, &str) -> Option<String>,
    keys: impl Fn(&str) -> Vec<String>,
) -> Option<Menu> {
    let title = value(ROOT, "MUIVerb")?;
    let icon = value(ROOT, "Icon")?;
    let program = icon.strip_suffix(",0")?;
    let extensions = value(ROOT, "Extensions")?;
    let is_archive = |(path, folder): &(PathBuf, bool)| {
        !folder
            && path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| {
                    extensions
                        .split_ascii_whitespace()
                        .any(|e| e.eq_ignore_ascii_case(ext))
                })
    };
    let first = item(0)?;
    // Stop at the first ordinary item. Do not read file contents or allocate
    // a list of paths on the Explorer UI thread.
    let archives =
        is_archive(&first) && (1..count).all(|i| item(i).as_ref().is_some_and(is_archive));
    let class = if archives { "Archive" } else { "File" };
    let menu = format!(r"Software\Classes\BabyDeer.Menu.{class}\shell");
    let stem = std::cell::LazyCell::new(|| {
        let name = babydeer_formats::engine().suggested_stem(&first.0, count > 1, first.1);
        visible(&name).replace('&', "&&")
    });
    let mut entries = keys(&menu);
    entries.sort();
    let verbs = entries
        .into_iter()
        .filter_map(|key| {
            let key = format!(r"{menu}\{key}");
            let mut title = value(&key, "MUIVerb")?;
            let id = value(&format!(r"{key}\command"), "DelegateExecute")?;
            let class = id.strip_prefix('{')?.strip_suffix('}')?;
            if class.len() != 36 || !class.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                return None;
            }
            let line = value(&format!(r"Software\Classes\CLSID\{id}\LocalServer32"), "")?;
            let command = line.strip_prefix(&format!("\"{program}\" --shell-verb "))?;
            if let Some(extension @ ("zip" | "7z")) = command.strip_prefix("compress-")
                && let Some(template) = value(ROOT, "CompressTo")
            {
                title = template.replace("{name}", &format!("{}.{extension}", *stem));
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
    fn only_the_installed_commands_in_order_for_the_selection() {
        let mut values = BTreeMap::new();
        let gui = r"C:\갤러리\BabyDeer\babydeer-gui.exe";
        for (key, text) in [
            ("Extensions", "zip egg".into()),
            ("MUIVerb", "아기사슴".into()),
            ("Icon", format!("{gui},0")),
            ("CompressTo", "{name}로 압축하기".into()),
        ] {
            values.insert((ROOT.to_owned(), key), text);
        }
        for (kind, number, label, id) in [
            ("Archive", 2, "Extract to…", "extract-to"),
            ("Archive", 1, "Open", "open"),
            ("File", 3, "ZIP", "compress-zip"),
            ("File", 4, "7z", "compress-7z"),
            ("File", 5, "아기사슴으로 압축하기…", "compress"),
            ("File", 6, "Preset {name}", "compress-preset xyz"),
        ] {
            let item = format!(r"Software\Classes\BabyDeer.Menu.{kind}\shell\{number:02}");
            let server = format!("{{05c5a6c4-6ba2-4467-96a1-507bc828651{number}}}");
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
        let labels = |items: &[(&str, bool)]| {
            read(
                items.len() as u32,
                |i| {
                    items
                        .get(i as usize)
                        .map(|(path, folder)| (PathBuf::from(path), *folder))
                },
                |key, name| values.get(&(key.to_owned(), name)).cloned(),
                |_| (1..=6).rev().map(|i| format!("{i:02}")).collect(),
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
        let compress = |stem: &str| {
            [
                format!("{stem}.zip로 압축하기"),
                format!("{stem}.7z로 압축하기"),
                "아기사슴으로 압축하기…".to_owned(),
                "Preset {name}".to_owned(),
            ]
        };
        assert_eq!(
            labels(&[("a.egg", false), ("b.ZIP", false)]),
            ["Open", "Extract to…"]
        );
        assert_eq!(labels(&[("abc.txt", false)]), compress("abc"));
        assert_eq!(labels(&[("a & b.jpg", false)]), compress("a && b"));
        assert_eq!(labels(&[("a.zip", true)]), compress("a.zip"));
        let archive = ("사진/a.zip", false);
        let file = ("사진/b.jpg", false);
        assert_eq!(labels(&[archive, file]), compress("사진"));
        assert_eq!(labels(&[file, archive]), compress("사진"));
        assert!(labels(&[]).is_empty());
        assert!(
            read(
                1,
                |_| Some(("a.egg".into(), false)),
                |_, _| None,
                |_| Vec::new()
            )
            .is_none()
        );
    }
}
