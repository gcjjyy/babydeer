//! Quick Actions: entries in the right-click menu of Finder and below its preview.
//! Each one is a small workflow of Automator:
//!
//! ```text
//! ~/Library/Services/babydeer-01-extract-here.workflow/Contents
//!     Info.plist            name of the entry, types of files it is for
//!     document.wflow        runs the command below
//!     Resources/icon.png
//! ```
//!
//! The command starts the app itself instead of its program, so that it comes to the
//! front, and so that macOS knows who wants to read the files:
//!
//! ```text
//! /usr/bin/open -n -a '/Applications/Baby Deer.app' --args --shell-verb extract-here "$@"
//! ```
//!
//! Finder sorts the entries of all programs by name and has no submenus, therefore
//! each name begins with that of the program. An entry only appears if it fits all
//! selected files.
//!
//! The workflow and the way to switch it on were learned from context-menu,
//! <https://github.com/hivepaas/context-menu-rs>, MIT, Copyright (c) 2026 HivePaaS.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::{Result, ResultExt as _};

use super::mac::Mac;
use crate::{
    MenuAction, MenuCommand, Texts,
    command::{RegisteredMenu, actions_in},
    table::{System, TYPES},
    unix::{User, files},
    xml::{escape, unescape},
};

const WORKFLOW: &str = include_str!("quick_action.wflow");
/// Key in the `Info.plist` that only our workflows have. It names the app.
const MARK: &str = "BabyDeerApp";
/// Written before the workflow so a refresh can finish an interrupted installation.
const ACTION: &str = "BabyDeerAction";
/// All files and folders. An app is a package: a folder that looks like a file.
const ANYTHING: [&str; 3] = ["public.data", "com.apple.package", "public.folder"];

fn services(user: &User) -> PathBuf {
    user.home.join("Library/Services")
}

/// A workflow that belongs to Baby Deer.
struct QuickAction {
    path: PathBuf,
    info: String,
    workflow: String,
}

impl QuickAction {
    fn info_path(&self) -> PathBuf {
        self.path.join("Contents/Info.plist")
    }

    fn workflow_path(&self) -> PathBuf {
        self.path.join("Contents/document.wflow")
    }

    fn icon_path(&self) -> PathBuf {
        self.path.join("Contents/Resources/icon.png")
    }

    fn label(&self) -> String {
        string_of(&self.info, "default").unwrap_or_default()
    }
}

/// The string that belongs to a key in a property list of ours.
fn string_of(plist: &str, key: &str) -> Option<String> {
    let (_, rest) = plist.split_once(&format!("<key>{key}</key>"))?;
    let (_, rest) = rest.split_once("<string>")?;
    let (value, _) = rest.split_once("</string>")?;
    Some(unescape(value))
}

/// Those that are there, also of other versions and incomplete ones.
fn installed(user: &User) -> Vec<QuickAction> {
    let read = |path: PathBuf| {
        let info = fs::read_to_string(path.join("Contents/Info.plist")).ok()?;
        let workflow = fs::read_to_string(path.join("Contents/document.wflow"));
        string_of(&info, MARK).is_some().then(|| QuickAction {
            path,
            info,
            workflow: workflow.unwrap_or_default(),
        })
    };
    let paths = files::entries(&services(user)).into_iter();
    paths.filter_map(read).collect()
}

pub fn registered(user: &User) -> Option<RegisteredMenu> {
    let actions = installed(user);
    let program = string_of(&actions.first()?.info, MARK)?.into();
    let mut enabled = Vec::new();
    for action in actions {
        let id = string_of(&action.info, ACTION);
        let command = match &id {
            Some(id) => MenuAction::from_id(id),
            None => actions_in(&unescape(&action.workflow)).first().copied(),
        };
        if let Some(command) = command.filter(|c| !enabled.contains(c)) {
            enabled.push(command);
            // Before 0.2.1 Extract Here performed smart extraction. Keep that
            // choice available on upgrade, but respect later changes to the menu.
            if id.is_none()
                && command == MenuAction::ExtractHere
                && !enabled.contains(&MenuAction::ExtractSmart)
            {
                enabled.push(MenuAction::ExtractSmart);
            }
        }
    }
    Some(RegisteredMenu {
        program,
        actions: enabled,
    })
}

pub fn install(
    mac: &dyn Mac,
    user: &User,
    app: &Path,
    texts: &Texts,
    commands: &[MenuCommand],
) -> Result<()> {
    let wanted = wanted(mac, user, app, texts, commands);
    replace(mac, app, &installed(user), &wanted)
}

/// Like `install`, unless the menu is not there any more. Asking the system about types
/// takes a while, and somebody may remove the menu in the meantime.
pub fn refresh(
    mac: &dyn Mac,
    user: &User,
    app: &Path,
    texts: &Texts,
    commands: &[MenuCommand],
) -> Result<()> {
    let wanted = wanted(mac, user, app, texts, commands);
    let before = installed(user);
    if before.is_empty() {
        return Ok(());
    }
    replace(mac, app, &before, &wanted)
}

fn wanted(
    mac: &dyn Mac,
    user: &User,
    app: &Path,
    texts: &Texts,
    commands: &[MenuCommand],
) -> Vec<QuickAction> {
    let types = TYPES.iter().filter(|t| t.is_in_menu(System::Macos));
    let mut archives = BTreeSet::new();
    for ty in types {
        // Include the app's own declarations even before Launch Services has
        // indexed this installation, as well as aliases from other archivers.
        archives.extend(ty.uti.id());
        archives.extend(ty.last_extensions().flat_map(|e| mac.types_of(e)));
    }
    let anything = ANYTHING.map(str::to_owned).into();
    let quick_action = |(i, command): (usize, &MenuCommand)| {
        let name = format!("babydeer-{:02}-{}.workflow", i + 1, command.id());
        let types = if command.is_for_archives() {
            &archives
        } else {
            &anything
        };
        QuickAction {
            path: services(user).join(name),
            info: info(app, command.id(), &texts.label_among_others(command), types),
            workflow: WORKFLOW.replace("@COMMAND@", &escape(&command_line(app, command))),
        }
    };
    commands.iter().enumerate().map(quick_action).collect()
}

fn replace(
    mac: &dyn Mac,
    app: &Path,
    before: &[QuickAction],
    wanted: &[QuickAction],
) -> Result<()> {
    let is_same = |(a, b): (&QuickAction, &QuickAction)| {
        a.path == b.path && a.info == b.info && a.workflow == b.workflow
    };
    let labels: Vec<String> = wanted.iter().map(QuickAction::label).collect();
    if before.len() == wanted.len() && before.iter().zip(wanted).all(is_same) {
        // Service preferences can disappear separately from the files.
        if mac.switch_on(&labels) {
            mac.update_menu();
        }
        return Ok(());
    }
    let old = before.iter().map(QuickAction::label);
    let old: Vec<String> = old.filter(|label| !labels.contains(label)).collect();
    // If this is interrupted, everything is done again as long as files are missing.
    // That is why the switches come first. The entries that are not wanted any more
    // come last, or others would be lost.
    mac.forget(&old);
    mac.switch_on(&labels);
    let icon = mac.icon_of(app);
    // One damaged workflow must not keep Finder from seeing other actions.
    let written = crate::attempt_all(wanted.iter().map(|action| {
        files::write(&action.info_path(), &action.info, false)?;
        files::write(&action.workflow_path(), &action.workflow, false)?;
        if let Some(icon) = &icon {
            files::write(&action.icon_path(), icon, false)?;
        }
        Ok(())
    }));
    let is_wanted = |old: &QuickAction| wanted.iter().any(|action| action.path == old.path);
    let result = written.and_then(|()| delete(before.iter().filter(|old| !is_wanted(old))));
    mac.update_menu();
    result
}

pub fn remove(mac: &dyn Mac, user: &User) -> Result<()> {
    let actions = installed(user);
    if actions.is_empty() {
        return Ok(());
    }
    mac.forget(&actions.iter().map(QuickAction::label).collect::<Vec<_>>());
    let result = delete(&actions);
    super::remove_if_empty(Some(&services(user)));
    mac.update_menu();
    result
}

/// The `Info.plist` is written first and deleted last, because it has the mark by
/// which the rest is found again.
fn delete<'a>(actions: impl IntoIterator<Item = &'a QuickAction>) -> Result<()> {
    crate::attempt_all(actions.into_iter().map(|action| {
        files::remove(&action.workflow_path())?;
        files::remove(&action.icon_path())?;
        fs::remove_dir_all(&action.path).at_path(&action.path)
    }))
}

fn command_line(app: &Path, command: &MenuCommand) -> String {
    let word = |word: &str| format!("'{}'", word.replace('\'', r"'\''"));
    let arguments: Vec<String> = command
        .arguments()
        .iter()
        .map(|argument| word(argument))
        .collect();
    format!(
        "/usr/bin/open -n -a {} --args {} \"$@\"",
        word(&app.display().to_string()),
        arguments.join(" ")
    )
}

fn info(app: &Path, action: &str, label: &str, types: &BTreeSet<String>) -> String {
    let types = types
        .iter()
        .map(|t| format!("\t\t\t\t<string>{}</string>\n", escape(t)));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>{MARK}</key>
	<string>{app}</string>
	<key>{ACTION}</key>
	<string>{action}</string>
	<key>NSServices</key>
	<array>
		<dict>
			<key>NSBackgroundColorName</key>
			<string>background</string>
			<key>NSIconName</key>
			<string>icon</string>
			<key>NSMenuItem</key>
			<dict>
				<key>default</key>
				<string>{label}</string>
			</dict>
			<key>NSMessage</key>
			<string>runWorkflowAsService</string>
			<key>NSRequiredContext</key>
			<dict>
				<key>NSApplicationIdentifier</key>
				<string>com.apple.finder</string>
			</dict>
			<key>NSSendFileTypes</key>
			<array>
{types}			</array>
		</dict>
	</array>
</dict>
</plist>
"#,
        app = escape(&app.display().to_string()),
        action = escape(action),
        label = escape(label),
        types = types.collect::<String>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MenuAction;

    #[test]
    fn a_shell_understands_the_command() {
        let preset = MenuCommand::Preset("it's 100% \"$HOME\"".to_owned());
        let line = command_line(Path::new("/a b/Baby'Deer.app"), &preset);
        let script = line.replace("/usr/bin/open", "printf '%s|'");
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &script, "sh", "/x y/a.zip", "/b"])
            .output()
            .unwrap();
        let expected = "-n|-a|/a b/Baby'Deer.app|--args|--shell-verb|compress-preset|\
                        it's 100% \"$HOME\"|/x y/a.zip|/b|";
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
        // This is how it is read back.
        let test = MenuCommand::Action(MenuAction::Test);
        let lines = format!("{line}\n{}", command_line(Path::new("/T.app"), &test));
        assert_eq!(actions_in(&lines), [MenuAction::Test]);
    }

    #[test]
    fn values_are_found_again() {
        let info = info(
            Path::new("/A & <B>.app"),
            "extract-here",
            "\"Deer\": x & y",
            &BTreeSet::new(),
        );
        assert_eq!(string_of(&info, MARK).as_deref(), Some("/A & <B>.app"));
        assert_eq!(
            string_of(&info, "default").as_deref(),
            Some("\"Deer\": x & y")
        );
        assert_eq!(string_of(&info, "missing"), None);
    }
}
