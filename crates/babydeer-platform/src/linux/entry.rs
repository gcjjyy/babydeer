//! Desktop entries: how programs introduce themselves to a desktop.
//! <https://specifications.freedesktop.org/desktop-entry-spec/latest/>

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    path::{Path, PathBuf},
};

use super::places::Places;
use crate::Texts;

/// Our own entry. It differs between a package, which is there for everybody, and
/// a program that only one user has.
#[derive(Debug)]
pub struct Entry<'a> {
    /// Name of the file without `.desktop`. Desktops find the icon of a window by
    /// comparing its class with this name.
    pub id: &'a str,
    /// A path, or a name that is looked for in `$PATH`.
    pub program: &'a str,
    pub icon: &'a str,
    pub mime: &'a [&'a str],
    /// The first one is for all languages that have none of their own.
    pub texts: &'a [(&'a str, &'a Texts)],
}

impl Entry<'_> {
    pub fn render(&self) -> String {
        let mut names = String::new();
        for (key, text) in [
            ("Name", "program"),
            ("GenericName", "genericName"),
            ("Comment", "summary"),
            ("Keywords", "keywords"),
        ] {
            for (i, (language, texts)) in self.texts.iter().enumerate() {
                let mut text = value(texts.get(text));
                if key == "Keywords" {
                    text.insert_str(0, "zip;7z;rar;egg;alz;babydeer;");
                    text.push(';');
                }
                let _ = match i {
                    0 => writeln!(names, "{key}={text}"),
                    _ => writeln!(names, "{key}[{}]={text}", language.replace('-', "_")),
                };
            }
        }
        let mime: String = self.mime.iter().map(|name| format!("{name};")).collect();
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             {names}\
             Exec={} %F\n\
             TryExec={}\n\
             Icon={}\n\
             Terminal=false\n\
             StartupNotify=true\n\
             StartupWMClass={}\n\
             Categories=Utility;Archiving;Compression;\n\
             MimeType={mime}\n",
            exec(self.program),
            value(self.program),
            self.icon,
            self.id,
        )
    }
}

/// One argument in an `Exec` line, escaped as a value of the file.
///
/// It is only quoted if the specification demands it: `xdg-open` and `xdg-mime` do
/// not understand quotes and take a quoted program for missing.
pub fn exec(argument: &str) -> String {
    let reserved = |c: char| c.is_whitespace() || "\"'\\><~|&;$*?#()`".contains(c);
    let escaped = argument.replace('%', "%%");
    if !argument.is_empty() && !argument.contains(reserved) {
        return escaped;
    }
    let mut quoted = String::from("\"");
    for c in escaped.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    value(&quoted)
}

/// Escapes for any text in a desktop entry.
pub fn value(text: &str) -> String {
    text.replace('\\', r"\\")
        .replace('\n', r"\n")
        .replace('\t', r"\t")
        .replace('\r', r"\r")
}

/// What has to be known about an installed entry of any program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub icon: String,
    /// The program it starts. Desktops ignore an entry whose program is gone.
    pub program: PathBuf,
}

impl Installed {
    /// `None` if desktops would ignore the entry. The key `Hidden` makes no difference:
    /// GNOME and others open files with a hidden program if it was chosen before.
    pub fn read(text: &str, places: &Places) -> Option<Self> {
        let get = |key: &str| get(text, key);
        // There are also links and folders.
        if get("Type").is_some_and(|kind| kind != "Application") {
            return None;
        }
        let find = |program: &str| {
            let path = Path::new(program);
            if path.is_absolute() {
                Some(path.to_path_buf()).filter(|p| p.is_file())
            } else {
                places.user.program(program)
            }
        };
        let program = find(&first_word(&get("Exec")?))?;
        if let Some(needed) = get("TryExec").filter(|p| !p.is_empty()) {
            find(&needed)?;
        }
        Some(Installed {
            name: get("Name").unwrap_or_default(),
            icon: get("Icon").unwrap_or_default(),
            program,
        })
    }
}

/// The types an entry lists.
pub fn types(text: &str) -> BTreeSet<String> {
    let types = get(text, "MimeType").unwrap_or_default();
    let types = types.split(';').filter(|name| !name.is_empty());
    types.map(str::to_owned).collect()
}

/// The program an entry was made for, whether it still exists or not.
pub fn program(text: &str) -> Option<PathBuf> {
    let program = get(text, "TryExec").or_else(|| Some(first_word(&get(text, "Exec")?)));
    program.filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// A value of the main group, without escapes.
fn get(text: &str, key: &str) -> Option<String> {
    let lines = text
        .lines()
        .skip_while(|l| l.trim_end() != "[Desktop Entry]");
    let mut lines = lines.skip(1).take_while(|l| !l.starts_with('['));
    let value = lines.find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim_end() == key).then(|| value.trim())
    })?;
    let mut plain = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        plain.push(match (c, c == '\\') {
            (_, false) => c,
            (_, true) => match chars.next() {
                Some('s') => ' ',
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(other) => other,
                None => break,
            },
        });
    }
    Some(plain)
}

/// The program in a command line whose first level of escapes is removed already.
fn first_word(command: &str) -> String {
    let mut word = String::new();
    let mut quoted = false;
    let mut chars = command.trim_start().chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' => word.extend(chars.next()),
            c if c.is_whitespace() && !quoted => break,
            c => word.push(c),
        }
    }
    word.replace("%%", "%")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_only_what_needs_it() {
        assert_eq!(
            exec("/opt/아기사슴/babydeer-gui"),
            "/opt/아기사슴/babydeer-gui"
        );
        assert_eq!(exec("/home/a b/$x/t"), r#""/home/a b/\\$x/t""#);
        assert_eq!(exec(r"a\b"), r#""a\\\\b""#);
        assert_eq!(exec(""), "\"\"");
    }

    #[test]
    fn reads_what_it_writes() {
        for path in [
            "/usr/bin/true",
            "/home/h o'me/app $x/baby\"deer\"",
            r"/a\b/100% (1)/t",
        ] {
            let texts = Texts::default();
            let entry = Entry {
                id: "test",
                program: path,
                icon: "icon",
                mime: &["application/zip", "application/x-egg"],
                texts: &[("en", &texts)],
            };
            let text = format!("# comment\n{}", entry.render());
            assert_eq!(program(&text), Some(path.into()));
            let without = text.replace("TryExec=", "X-Nothing=");
            assert_eq!(program(&without), Some(path.into()), "{text}");
            assert!(text.contains("\nMimeType=application/zip;application/x-egg;\n"));
        }
    }

    #[test]
    fn entries_without_their_program_do_not_count() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::for_tests(folder.path());
        let read = |text: &str| Installed::read(&format!("[Desktop Entry]\n{text}"), &places);
        assert_eq!(read("Name=A\nExec=/no/such/program %f\n"), None);
        assert_eq!(
            read("Name=A\nExec=/bin/sh %f\nTryExec=/no/such/program\n"),
            None
        );
        assert_eq!(read("Type=Link\nName=A\nExec=/bin/sh\n"), None);
        let found = read("Name=A \\s b\nIcon=i\n[Other]\nExec=/bin/sh\n");
        assert_eq!(found, None, "belongs to another group");
        let found = read("Name = A\nExec=\"/bin/sh\" -c %f\n").unwrap();
        assert_eq!(
            (found.name.as_str(), found.program),
            ("A", "/bin/sh".into())
        );
    }
}
