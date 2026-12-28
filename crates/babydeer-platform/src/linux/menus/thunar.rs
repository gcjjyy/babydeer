//! Thunar, the file manager of Xfce: "custom actions", all in one file.
//! <https://docs.xfce.org/xfce/thunar/custom-actions>
//!
//! ```xml
//! <actions>
//! <action>
//!     <name>Extract here</name>
//!     <submenu>Baby Deer</submenu>
//!     <unique-id>babydeer-01-extract-here</unique-id>
//!     <command>'/usr/bin/babydeer-gui' --shell-verb extract-here %F</command>
//!     <patterns>*.zip;*.ZIP</patterns>
//!     <other-files/>
//! </action>
//! </actions>
//! ```
//!
//! The user's own actions are in the same file, which replaces the one of the
//! system. Thunar may write it again in its own way, but it keeps our ids, and
//! these are how we find our part. Submenus exist since Thunar 4.18.
//!
//! The file is read at the start of the program, which often keeps running when its
//! windows are closed.

use std::{collections::BTreeSet, fmt::Write as _, fs, ops::Range, path::PathBuf};

use babydeer_core::{Error, Result};

use super::{Contents, FileManager, endings, shell_word, without_shortcut};
use crate::{
    MenuCommand,
    command::{FLAG, RegisteredMenu, actions_in},
    linux::places::Places,
    unix::files,
    xml::escape,
};

pub const THUNAR: FileManager = FileManager {
    programs: &["thunar"],
    install,
    remove,
    find,
};

const OURS: &str = "<unique-id>babydeer-";
const EMPTY: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n</actions>\n";
const KINDS: [&str; 5] = [
    "audio-files",
    "image-files",
    "other-files",
    "text-files",
    "video-files",
];

fn path(places: &Places) -> PathBuf {
    places.config.join("Thunar/uca.xml")
}

/// What Thunar uses as long as the user has no file.
fn of_the_system(places: &Places) -> String {
    let mut paths = places
        .config_dirs
        .iter()
        .map(|folder| folder.join("Thunar/uca.xml"));
    let found = paths.find_map(|path| fs::read_to_string(path).ok());
    found.unwrap_or_else(|| EMPTY.to_owned())
}

fn install(places: &Places, contents: &Contents<'_>) -> Result<()> {
    let path = path(places);
    let before = files::read(&path)?.unwrap_or_else(|| of_the_system(places));
    let mut new = actions(contents);
    let old = Elements::of(&before).actions.into_iter();
    let old: BTreeSet<_> = old.filter_map(|range| verb(before.get(range)?)).collect();
    let is_same_menu = old == new.iter().filter_map(|action| verb(action)).collect();
    // The user may have moved them, so each stays where it is. If the menu has other
    // entries now, all go to the place of the first one.
    let text = replace_ours(&before, |old| {
        if is_same_menu {
            let i = new.iter().position(|new| verb(new) == verb(old))?;
            Some(new.remove(i))
        } else {
            (!new.is_empty()).then(|| std::mem::take(&mut new).join("\n"))
        }
    });
    let mut text = text.replace("<actions/>", "<actions>\n</actions>");
    let end = Elements::of(&text).end.ok_or_else(|| {
        Error::corrupt("the file with the actions of thunar is damaged").with_path(&path)
    })?;
    let rest: String = new.iter().map(|action| format!("{action}\n")).collect();
    text.insert_str(end, &rest);
    files::write(&path, &text, false).map(drop)
}

/// The elements for the menu, in the way Thunar itself writes them.
fn actions(contents: &Contents<'_>) -> Vec<String> {
    // Upper and lower case are different here.
    let endings = endings();
    let patterns = endings
        .iter()
        .flat_map(|e| [format!("*{e}"), format!("*{}", e.to_uppercase())]);
    let patterns = patterns.collect::<Vec<_>>().join(";");
    let action = |(name, command): &(String, MenuCommand)| {
        let archives = command.is_for_archives();
        let line: Vec<String> = contents.line(command).into_iter().map(shell_word).collect();
        let mut text = format!(
            "<action>\n\t<icon>{}</icon>\n\t<name>{}</name>\n\t<submenu>{}</submenu>\n\
             \t<unique-id>babydeer-{name}</unique-id>\n\t<command>{} %F</command>\n\
             \t<description></description>\n\t<range></range>\n\t<patterns>{}</patterns>\n",
            escape(contents.icon),
            escape(&without_shortcut(&contents.texts.label(command))),
            escape(contents.texts.program()),
            escape(&line.join(" ").replace('%', "%%")),
            if archives { patterns.as_str() } else { "*" },
        );
        let folders = (!archives).then_some("directories");
        for kind in folders.into_iter().chain(KINDS) {
            let _ = writeln!(text, "\t<{kind}/>");
        }
        text + "</action>"
    };
    contents.commands.iter().map(action).collect()
}

fn remove(places: &Places) -> Result<()> {
    let path = path(places);
    let Some(before) = files::read_any(&path)?.filter(|text| text.contains(OURS)) else {
        return Ok(());
    };
    let after = replace_ours(&before, |_| None);
    if after == of_the_system(places) && !path.is_symlink() {
        // It was only made for our entries. The folder belongs to Thunar.
        files::remove(&path).map(drop)
    } else {
        files::write_back(&path, &after).map(drop)
    }
}

fn find(places: &Places) -> Option<RegisteredMenu> {
    let text = fs::read_to_string(path(places)).ok()?;
    let elements = Elements::of(&text).actions.into_iter();
    let ours = elements
        .filter_map(|range| text.get(range))
        .filter(|action| verb(action).is_some());
    let commands: Vec<String> = ours.filter_map(command).collect();
    let (program, _) = commands.first()?.split_once(FLAG)?;
    Some(RegisteredMenu {
        // Thunar decides itself how it writes characters with a special meaning.
        program: shell_text(program.trim()).into(),
        actions: actions_in(&commands.join("\n")),
    })
}

/// The command of an `<action>`.
fn command(action: &str) -> Option<String> {
    let (_, rest) = action.split_once("<command>")?;
    let (command, _) = rest.split_once("</command>")?;
    let plain = command
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    Some(plain.replace("%%", "%"))
}

/// What an action of ours does. The user can give it another command, and then it is
/// not ours any more.
fn verb(action: &str) -> Option<String> {
    let command = command(action).filter(|_| action.contains(OURS))?;
    let (_, verb) = command.split_once(FLAG)?;
    Some(verb.to_owned())
}

/// The opposite of [`shell_word`].
fn shell_text(word: &str) -> String {
    let inner = word
        .strip_prefix('\'')
        .and_then(|word| word.strip_suffix('\''));
    inner.unwrap_or(word).replace(r"'\''", "'")
}

/// Puts new elements in the place of ours, or removes them.
fn replace_ours(text: &str, mut new: impl FnMut(&str) -> Option<String>) -> String {
    let mut result = String::new();
    let mut from = 0;
    for Range { start, end } in Elements::of(text).actions {
        let Some(old) = text.get(start..end).filter(|old| verb(old).is_some()) else {
            continue;
        };
        result.push_str(text.get(from..start).unwrap_or_default());
        from = end;
        if let Some(new) = new(old) {
            result.push_str(&new);
        } else if text.get(end..).is_some_and(|rest| rest.starts_with('\n')) {
            from += 1;
        }
    }
    result + text.get(from..).unwrap_or_default()
}

/// Where the parts of the file are. This is enough to leave everything else alone,
/// which programs that parse XML and write it again do not.
struct Elements {
    actions: Vec<Range<usize>>,
    /// The end tag of the list, in front of which more fit.
    end: Option<usize>,
}

impl Elements {
    fn of(text: &str) -> Self {
        let mut elements = Elements {
            actions: Vec::new(),
            end: None,
        };
        let mut start = None;
        let mut position = 0;
        while let Some(rest) = text.get(position..)
            && let Some(next) = rest.find('<')
        {
            let begin = position + next;
            let tag = rest.get(next..).unwrap_or_default();
            // Tags inside of comments are none.
            let close = match tag {
                tag if tag.starts_with("<!--") => "-->",
                tag if tag.starts_with("<![CDATA[") => "]]>",
                _ => ">",
            };
            let len = tag.find(close).map_or(tag.len(), |at| at + close.len());
            position = begin + len;
            match tag.get(..len).unwrap_or_default() {
                "<action>" => start = Some(begin),
                "</action>" => elements
                    .actions
                    .extend(start.take().map(|start| start..position)),
                "</actions>" => elements.end = Some(begin),
                _ => {}
            }
        }
        elements
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MenuAction, MenuCommand, Texts};

    /// With an example in a comment, as people leave it behind.
    const FILE: &str = "<?xml version=\"1.0\"?>\n<actions>\n\
        <!-- <action><unique-id>babydeer-old</unique-id></action> </actions> -->\n\
        <action>\n\t<name>A &amp; b</name>\n\t<command>x</command>\n</action></actions>\n";

    fn contents(texts: &Texts) -> Contents<'_> {
        let program = std::path::Path::new("/a b/it's & <x>");
        let commands = vec![
            MenuCommand::Action(MenuAction::Open),
            MenuCommand::Action(MenuAction::Compress),
            MenuCommand::Preset("100% _a_".to_owned()),
        ];
        Contents::new(program, "icon", texts, commands).unwrap()
    }

    #[test]
    fn the_users_own_actions_stay() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::for_tests(folder.path());
        fs::create_dir_all(path(&places).parent().unwrap()).unwrap();
        fs::write(path(&places), FILE).unwrap();
        let texts = Texts::default();
        for _ in 0..2 {
            install(&places, &contents(&texts)).unwrap();
        }
        let text = fs::read_to_string(path(&places)).unwrap();
        assert_eq!(text.matches("<unique-id>babydeer-01-open<").count(), 1);
        assert!(text.contains("<name>Compress: 100% __a__</name>"));
        assert!(text.contains("--shell-verb compress-preset '100%% _a_' %F</command>"));
        let found = RegisteredMenu {
            program: "/a b/it's & <x>".into(),
            actions: vec![MenuAction::Open, MenuAction::Compress],
        };
        assert_eq!(find(&places), Some(found));
        remove(&places).unwrap();
        assert_eq!(fs::read_to_string(path(&places)).unwrap(), FILE);
    }

    /// Thunar lets the user move all actions, and change them.
    #[test]
    fn the_users_arrangement_stays() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::for_tests(folder.path());
        let read = || fs::read_to_string(path(&places)).unwrap();
        fs::create_dir_all(path(&places).parent().unwrap()).unwrap();
        fs::write(path(&places), FILE).unwrap();
        let texts = Texts::default();
        install(&places, &contents(&texts)).unwrap();
        let text = read();
        let elements = Elements::of(&text).actions.into_iter();
        let [mine, open, compress, preset] =
            <[&str; 4]>::try_from(elements.map(|e| &text[e]).collect::<Vec<_>>()).unwrap();
        let file = |actions: &[&str]| format!("<actions>\n{}\n</actions>\n", actions.join("\n"));
        let arranged = file(&[compress, mine, preset, open]);
        fs::write(path(&places), &arranged).unwrap();
        install(&places, &contents(&texts)).unwrap();
        assert_eq!(read(), arranged);

        // An action with another command is not ours any more.
        let own = open.replace("--shell-verb", "--other");
        fs::write(path(&places), file(&[compress, &own, preset])).unwrap();
        install(&places, &contents(&texts)).unwrap();
        assert_eq!(read(), file(&[open, compress, preset, &own]));
        remove(&places).unwrap();
        assert_eq!(read(), file(&[&own]));
    }

    #[test]
    fn starts_with_the_actions_of_the_system() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::for_tests(folder.path());
        let system = folder.path().join("etc/xdg/Thunar/uca.xml");
        fs::create_dir_all(system.parent().unwrap()).unwrap();
        fs::write(&system, FILE).unwrap();
        let texts = Texts::default();
        install(&places, &contents(&texts)).unwrap();
        assert!(
            fs::read_to_string(path(&places))
                .unwrap()
                .contains("A &amp; b")
        );
        remove(&places).unwrap();
        assert!(!path(&places).exists());
        fs::write(path(&places), "half a fi").unwrap();
        assert!(install(&places, &contents(&texts)).is_err());
        assert_eq!(fs::read_to_string(path(&places)).unwrap(), "half a fi");
    }
}
