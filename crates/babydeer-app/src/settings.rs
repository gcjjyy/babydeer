//! Settings, kept in `config.json`.
//!
//! The file contains only what somebody has changed, so that new versions can
//! improve the defaults. Keys this version does not know are left alone.

use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use babydeer_core::{Error, ErrorCode, Patterns, Result, ResultExt, charset::CodePage, output};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    dirs::home,
    i18n,
    options::{ConflictPolicy, CreateOptions, FolderMode},
    paths,
    problem::Problem,
    size::parse_size,
    store::{Content, JsonFile, MAX_LEN},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The first start has been completed or skipped.
    pub setup_done: bool,
    /// Language code, or `None` for the language of the system.
    pub language: Option<String>,
    pub theme: Theme,
    pub accent: Accent,
    /// Remember recently opened archives.
    pub remember: bool,
    /// Use the thumbnail grid when most entries are pictures.
    pub auto_pictures: bool,
    pub check_updates: bool,
    /// Only the desktop start screen may automatically install a verified release.
    pub auto_install_updates: bool,
    pub extract: ExtractSettings,
    pub create: CreateSettings,
    pub presets: Vec<Preset>,
    pub extract_presets: Vec<ExtractPreset>,
    /// Try saved passwords before asking for one.
    pub use_saved_passwords: bool,
    /// 0 means one per processor.
    pub threads: u32,
    /// Leave the processor to other programs while working.
    pub low_priority: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    #[default]
    Green,
    Blue,
    Violet,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExtractSettings {
    /// Zero retains the engine's defaults.
    pub max_files: u64,
    pub max_mib: u64,
    pub folder: FolderMode,
    pub conflicts: ConflictPolicy,
    pub destination: Destination,
    /// Show the folder in the file manager afterwards.
    pub open_folder: bool,
    /// Close an idle desktop window after extraction succeeds.
    pub close_window: bool,
    /// Move the archive to the trash if everything was extracted.
    pub trash_archive: bool,
    /// Leave out `__MACOSX`, `.DS_Store` and the like.
    pub skip_junk: bool,
    /// Patterns of files to leave out.
    pub exclude: Vec<String>,
    pub double_click: DoubleClick,
    /// Encoding of file names in old archives, or `None` to detect it.
    pub encoding: Option<String>,
}

impl ExtractSettings {
    pub(crate) fn limits(&self) -> babydeer_core::Limits {
        let mut limits = babydeer_core::Limits::default();
        if self.max_files > 0 {
            limits.max_entries = Some(self.max_files);
        }
        if self.max_mib > 0 {
            limits.max_total_bytes = Some(self.max_mib.saturating_mul(1 << 20));
        }
        limits
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DateSuffix {
    #[default]
    None,
    Date,
    DateTime,
    Custom,
}

/// Where extracted files and new archives go.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Destination {
    /// The folder the archive is in, or the files that become one.
    #[default]
    Beside,
    Folder {
        #[serde(with = "crate::paths")]
        path: PathBuf,
    },
}

/// What a double click on an archive does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DoubleClick {
    #[default]
    Open,
    Extract,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CreateSettings {
    #[serde(flatten)]
    pub options: CreateOptions,
    pub skip_junk: bool,
    /// Patterns of files to leave out.
    pub exclude: Vec<String>,
    pub destination: Destination,
    /// Pack what symbolic links lead to instead of the links.
    pub follow_links: bool,
    pub date_suffix: DateSuffix,
    pub name_template: String,
}

/// Local right-click shortcuts. The menu carries only the name of the preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractPreset {
    pub name: String,
    #[serde(with = "crate::paths")]
    pub path: PathBuf,
    pub folder: FolderMode,
    pub conflicts: ConflictPolicy,
}

/// Options for new archives under a name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub name: String,
    pub options: CreateOptions,
    /// Offer it in the right-click menu.
    #[serde(default)]
    pub in_menu: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            setup_done: false,
            language: None,
            theme: Theme::default(),
            accent: Accent::default(),
            remember: true,
            auto_pictures: false,
            check_updates: false,
            auto_install_updates: false,
            extract: ExtractSettings::default(),
            create: CreateSettings::default(),
            presets: Vec::new(),
            extract_presets: Vec::new(),
            use_saved_passwords: true,
            threads: 0,
            low_priority: false,
        }
    }
}

impl Default for ExtractSettings {
    fn default() -> Self {
        ExtractSettings {
            max_files: 0,
            max_mib: 0,
            folder: FolderMode::default(),
            conflicts: ConflictPolicy::default(),
            destination: Destination::default(),
            open_folder: false,
            close_window: false,
            trash_archive: false,
            skip_junk: true,
            exclude: Vec::new(),
            double_click: DoubleClick::default(),
            encoding: None,
        }
    }
}

impl Default for CreateSettings {
    fn default() -> Self {
        CreateSettings {
            // The desktop filters this preference by the format and whether a
            // password was provided. The command line still requires an opt-in.
            options: CreateOptions {
                encrypt_names: true,
                ..CreateOptions::default()
            },
            skip_junk: true,
            exclude: Vec::new(),
            destination: Destination::default(),
            date_suffix: DateSuffix::None,
            name_template: "%Y-%m-%d_{name}".into(),
            follow_links: false,
        }
    }
}

const SETUP_DONE: &str = "setupDone";
const EXTRACT_PRESETS: &str = "extractPresets";
const DESTINATIONS: [&str; 2] = ["extract.destination", "create.destination"];
const EXTRA: &str = "create.extra";

/// Whether an object is one value and not a group of settings.
fn is_one_value(key: &str) -> bool {
    DESTINATIONS.contains(&key) || key == EXTRA
}

impl Settings {
    /// All settings by their dotted names, e.g. `extract.trashArchive`.
    pub fn to_map(&self) -> BTreeMap<String, Value> {
        let mut out = BTreeMap::new();
        flatten("", self.to_value(), &mut out);
        out
    }

    pub fn get(&self, key: &str) -> Result<Value> {
        self.to_map().remove(key).ok_or_else(|| unknown_key(key))
    }

    /// Change one setting to what somebody has typed.
    ///
    /// Apart from JSON this accepts `yes` and `no`, sizes such as `25MB`, lists
    /// separated by commas, also of the form `key=value`, a path for a destination,
    /// and `auto` for everything that can be automatic.
    pub fn set(&mut self, key: &str, text: &str) -> Result<()> {
        self.get(key)?;
        let mut wrong_type = None;
        for value in interpretations(key, text) {
            match self.unchecked(key, value) {
                Ok(changed) => {
                    changed.check()?;
                    *self = changed;
                    return Ok(());
                }
                Err(e) => {
                    wrong_type.get_or_insert(e);
                }
            }
        }
        Err(wrong_type.unwrap_or_else(|| unknown_key(key)))
    }

    /// A copy with another value, if that is valid.
    fn with(&self, key: &str, value: Value) -> Result<Settings> {
        let settings = self.unchecked(key, value)?;
        settings.check()?;
        Ok(settings)
    }

    /// A copy with a value that has the right type at least.
    fn unchecked(&self, key: &str, value: Value) -> Result<Settings> {
        let mut all = self.to_value();
        put(&mut all, key, value);
        serde_json::from_value(all).map_err(|e| invalid_value(key, e.to_string()))
    }

    fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// Write all settings to a file, for another computer or as a copy.
    pub fn export(&self, path: &Path) -> Result<()> {
        let mut all = self.to_value();
        // It says something about this computer only.
        remove(&mut all, SETUP_DONE);
        remove(&mut all, EXTRACT_PRESETS);
        JsonFile::new(path.to_path_buf()).write(&all)
    }

    /// Read a file written by [`export`](Self::export). What is missing in it gets
    /// its default. One value that is not possible is enough to refuse it all.
    pub fn import(&self, path: &Path) -> Result<Settings> {
        let mut text = Vec::new();
        let file = File::open(path).at_path(path)?;
        let mut file = file.take(MAX_LEN);
        file.read_to_end(&mut text).at_path(path)?;
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
        let read = || {
            let stored: Value = serde_json::from_slice(text)
                .map_err(|e| Error::invalid_argument(format!("this is no JSON: {e}")))?;
            let mut settings = Settings {
                setup_done: self.setup_done,
                // Never install or redirect one-click shortcuts from an imported file.
                extract_presets: self.extract_presets.clone(),
                ..Settings::default()
            };
            let known = settings.to_map();
            let mut found = BTreeMap::new();
            flatten("", stored, &mut found);
            found.retain(|key, _| {
                known.contains_key(key) && key != SETUP_DONE && key != EXTRACT_PRESETS
            });
            if found.is_empty() {
                let message = "there are no settings of Baby Deer in this file";
                return Err(Error::invalid_argument(message));
            }
            for (key, value) in found {
                settings = settings.with(&key, value)?;
            }
            // Importing another computer's preferences cannot grant permission
            // to install software automatically.
            settings.auto_install_updates &=
                self.auto_install_updates && self.check_updates && settings.check_updates;
            Ok(settings)
        };
        read().map_err(|e: Error| e.with_path(path))
    }

    /// Rules the types do not express.
    fn check(&self) -> Result<()> {
        if let Some(language) = &self.language
            && !i18n::available().any(|l| l.code == language)
        {
            let known: Vec<_> = i18n::available().map(|l| l.code).collect();
            return Err(invalid_value(
                "language",
                format!("choose one of {}, or auto", known.join(", ")),
            ));
        }
        if let ConflictPolicy::Older | ConflictPolicy::Fail = self.extract.conflicts {
            return Err(invalid_value(
                "extract.conflicts",
                "expected one of `ask`, `rename`, `overwrite`, `newer`, `skip`",
            ));
        }
        if let Some(encoding) = &self.extract.encoding
            && CodePage::for_label(encoding).is_none()
        {
            return Err(invalid_value(
                "extract.encoding",
                "write for example cp949, shift_jis or utf-8",
            ));
        }
        let destinations = [&self.extract.destination, &self.create.destination];
        for (key, destination) in DESTINATIONS.into_iter().zip(destinations) {
            if let Destination::Folder { path } = destination
                && !path.is_absolute()
            {
                return Err(invalid_value(
                    key,
                    "write \"beside\" or the full path of a folder",
                ));
            }
        }
        if self.extract.max_mib > u64::MAX >> 20 {
            return Err(invalid_value("extract.maxMib", "size too large"));
        }
        if self.extract.max_files > 9_007_199_254_740_991 {
            return Err(invalid_value("extract.maxFiles", "file count too large"));
        }
        if self.threads > 1024 {
            return Err(invalid_value("threads", "at most 1024 are possible"));
        }
        check_options("create", &self.create.options)?;
        if !crate::names::valid_template(&self.create.name_template) {
            return Err(invalid_value(
                "create.nameTemplate",
                "use {name} once, optionally with %Y, %y, %m, %d, %H, %M, %S or %% and no path",
            ));
        }
        let patterns = [
            ("extract.exclude", &self.extract.exclude),
            ("create.exclude", &self.create.exclude),
        ];
        for (key, patterns) in patterns {
            Patterns::new(patterns).map_err(|e| invalid_value(key, e.message()))?;
        }
        if self.extract_presets.len() > 12 {
            return Err(invalid_value(
                EXTRACT_PRESETS,
                "at most 12 shortcuts are possible",
            ));
        }
        for (i, preset) in self.extract_presets.iter().enumerate() {
            let name = preset.name.trim();
            if name.is_empty()
                || name != preset.name
                || name.chars().count() > 48
                || babydeer_core::display::visible(name) != name
                || self.extract_presets.iter().take(i).any(|p| p.name == name)
            {
                return Err(invalid_value(
                    EXTRACT_PRESETS,
                    "use a unique, visible name up to 48 characters long",
                ));
            }
            if !preset.path.is_absolute()
                || preset
                    .path
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
            {
                return Err(invalid_value(
                    EXTRACT_PRESETS,
                    "use the full path of a folder",
                ));
            }
            if !matches!(
                preset.conflicts,
                ConflictPolicy::Ask | ConflictPolicy::Rename | ConflictPolicy::Skip
            ) {
                return Err(invalid_value(
                    EXTRACT_PRESETS,
                    "expected ask, rename or skip",
                ));
            }
        }
        for (i, preset) in self.presets.iter().enumerate() {
            if preset.name.trim().is_empty() {
                return Err(invalid_value("presets", "a preset needs a name"));
            }
            if self.presets.iter().take(i).any(|p| p.name == preset.name) {
                return Err(invalid_value(
                    "presets",
                    format!("the name {:?} is used twice", preset.name),
                ));
            }
            check_options("presets", &preset.options)?;
        }
        Ok(())
    }
}

fn check_options(key: &str, options: &CreateOptions) -> Result<()> {
    if options
        .extra
        .iter()
        .any(|(k, v)| k.is_empty() || v.is_empty())
    {
        return Err(invalid_value(
            &format!("{key}.extra"),
            "write for example dictionary=64m",
        ));
    }
    if options.level > 9 {
        return Err(invalid_value(
            &format!("{key}.level"),
            "the level goes from 0 to 9",
        ));
    }
    if options
        .volume_size
        .is_some_and(|size| size < output::MIN_VOLUME_SIZE)
    {
        return Err(invalid_value(
            &format!("{key}.volumeSize"),
            "parts have at least 64 KB",
        ));
    }
    Ok(())
}

fn unknown_key(key: &str) -> Error {
    Error::new(ErrorCode::NotFound, format!("there is no setting {key:?}"))
}

fn invalid_value(key: &str, why: impl AsRef<str>) -> Error {
    Error::invalid_argument(format!("{key}: {}", why.as_ref()))
}

/// Everything a typed text may mean, most special meaning first.
fn interpretations(key: &str, text: &str) -> Vec<Value> {
    let text = text.trim();
    if key == EXTRA && !text.starts_with('{') {
        let words = ["", "auto", "none"];
        let pairs = text.split(',').filter(|pair| !words.contains(&pair.trim()));
        let pairs = pairs.map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key.trim().to_owned(), json!(value.trim()))
        });
        return vec![Value::Object(pairs.collect())];
    }
    if DESTINATIONS.contains(&key) {
        return vec![match text {
            "beside" => json!({"kind": "beside"}),
            _ if text.starts_with('{') => serde_json::from_str(text).unwrap_or_default(),
            _ => json!({"kind": "folder", "path": paths::to_text(&expand_home(text))}),
        }];
    }
    let mut out = Vec::new();
    if key.ends_with("volumeSize")
        && let Ok(size) = parse_size(text)
    {
        out.push(json!(size));
    }
    match text.to_ascii_lowercase().as_str() {
        "yes" | "on" | "true" => out.push(json!(true)),
        "no" | "off" | "false" => out.push(json!(false)),
        "auto" | "automatic" if key == "threads" => out.push(json!(0)),
        "" | "auto" | "automatic" | "none" => out.push(Value::Null),
        _ => {}
    }
    out.extend(serde_json::from_str(text).ok());
    out.push(json!(text));
    let list = text.split(',').map(str::trim).filter(|t| !t.is_empty());
    out.push(json!(list.collect::<Vec<_>>()));
    // The error shown is that of the last attempt; plain text gives the best one.
    out.push(json!(text));
    out
}

/// `~/Downloads` is written without a shell in between.
fn expand_home(text: &str) -> PathBuf {
    match (text.strip_prefix('~'), home()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]),
        _ => PathBuf::from(text),
    }
}

fn flatten(prefix: &str, value: Value, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(map) if !is_one_value(prefix) => {
            for (key, value) in map {
                let key = if prefix.is_empty() {
                    key
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(&key, value, out);
            }
        }
        value => {
            out.insert(prefix.to_owned(), value);
        }
    }
}

/// Set the value at a dotted path, creating objects on the way.
fn put(root: &mut Value, key: &str, value: Value) {
    let mut target = root;
    for part in key.split('.') {
        if !target.is_object() {
            *target = Value::Object(Map::new());
        }
        let Value::Object(map) = target else { return };
        target = map.entry(part).or_insert(Value::Null);
    }
    *target = value;
}

/// Remove the value at a dotted path, and objects that become empty.
fn remove(root: &mut Value, key: &str) {
    let Value::Object(map) = root else { return };
    match key.split_once('.') {
        None => drop(map.remove(key)),
        Some((first, rest)) => {
            if let Some(inner) = map.get_mut(first) {
                remove(inner, rest);
                if inner.as_object().is_some_and(Map::is_empty) {
                    map.remove(first);
                }
            }
        }
    }
}

/// The file with the settings.
#[derive(Debug)]
pub struct SettingsFile(JsonFile);

impl SettingsFile {
    pub fn new(path: PathBuf) -> Self {
        SettingsFile(JsonFile::new(path))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Read what can be used and report the rest. Never fails, because the
    /// program has to start.
    pub fn load(&self) -> (Settings, Vec<Problem>) {
        let mut settings = Settings::default();
        let mut problems = Vec::new();
        let stored = match self.0.read() {
            Ok(Content::Missing) => return (settings, problems),
            Ok(Content::Value(value @ Value::Object(_))) => value,
            Ok(Content::Value(_)) => {
                problems.push(self.problem("the file with the settings contains something else"));
                return (settings, problems);
            }
            Ok(Content::Damaged(kept)) => {
                problems.push(self.problem(&match kept {
                    Some(path) => format!(
                        "the settings could not be read and were reset; the old file is now {}",
                        path.display()
                    ),
                    None => "the settings could not be read".to_owned(),
                }));
                return (settings, problems);
            }
            Err(e) => {
                problems.push(Problem::from(&e));
                return (settings, problems);
            }
        };
        let known = settings.to_map();
        let mut found = BTreeMap::new();
        flatten("", stored, &mut found);
        for (key, value) in found {
            if !known.contains_key(&key) {
                continue;
            }
            match settings.with(&key, value) {
                Ok(changed) => settings = changed,
                Err(e) => problems.push(Problem {
                    code: "setting_ignored",
                    message: e.message().to_owned(),
                    path: Some(self.0.path().display().to_string()),
                }),
            }
        }
        (settings, problems)
    }

    fn problem(&self, message: &str) -> Problem {
        Problem {
            code: "settings_damaged",
            message: message.to_owned(),
            path: Some(self.0.path().display().to_string()),
        }
    }

    /// Write what has changed between two versions. Whatever another process
    /// has changed in the meantime is kept.
    pub fn save(&self, old: &Settings, new: &Settings) -> Result<()> {
        new.check()?;
        let before = old.to_map();
        let changes: Vec<_> = new
            .to_map()
            .into_iter()
            .filter(|(key, value)| before.get(key) != Some(value))
            .collect();
        if changes.is_empty() {
            return Ok(());
        }
        self.0.update(|stored| {
            for (key, value) in changes {
                put(stored, &key, value);
            }
            Ok(())
        })
    }

    /// Forget the value of a setting, so that the default applies again.
    pub fn unset(&self, key: &str) -> Result<()> {
        self.0.update(|stored| {
            remove(stored, key);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn file(dir: &tempfile::TempDir) -> SettingsFile {
        SettingsFile::new(dir.path().join("config.json"))
    }

    #[test]
    fn imported_settings_cannot_enable_unattended_installs() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let enabled = Settings {
            check_updates: true,
            auto_install_updates: true,
            ..Settings::default()
        };
        enabled.export(&path).unwrap();
        let imported = Settings::default().import(&path).unwrap();
        assert!(imported.check_updates);
        assert!(!imported.auto_install_updates);
        assert!(enabled.import(&path).unwrap().auto_install_updates);
    }

    #[test]
    fn json_has_the_form_the_desktop_app_expects() {
        let value = Settings::default().to_value();
        assert_eq!(
            value,
            json!({
                "setupDone": false,
                "language": null,
                "theme": "system",
                "accent": "green",
                "checkUpdates": false,
                "autoInstallUpdates": false,
                "remember": true,
                "autoPictures": false,
                "extract": {
                    "folder": "smart",
                    "conflicts": "ask",
                    "destination": {"kind": "beside"},
                    "maxMib": 0,
                    "maxFiles": 0,
                    "openFolder": false,
                    "closeWindow": false,
                    "trashArchive": false,
                    "skipJunk": true,
                    "exclude": [],
                    "doubleClick": "open",
                    "encoding": null,
                },
                "create": {
                    "format": "zip",
                    "level": 5,
                    "method": null,
                    "cipher": null,
                    "encryptNames": true,
                    "solid": null,
                    "volumeSize": null,
                    "extra": {},
                    "test": false,
                    "trashSource": false,
                    "skipJunk": true,
                    "exclude": [],
                    "destination": {"kind": "beside"},
                    "dateSuffix": "none",
                    "nameTemplate": "%Y-%m-%d_{name}",
                    "followLinks": false,
                },
                "presets": [],
                "extractPresets": [],
                "useSavedPasswords": true,
                "threads": 0,
                "lowPriority": false,
            })
        );
        assert_eq!(
            serde_json::from_value::<Settings>(value).unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn single_settings_are_typed_by_people() {
        let mut settings = Settings::default();
        let folder = std::env::temp_dir();
        for (key, text, expected) in [
            ("remember", "no", json!(false)),
            ("extract.trashArchive", "TRUE", json!(true)),
            ("extract.folder", "always", json!("always")),
            ("extract.encoding", "949", json!("949")),
            ("extract.encoding", "auto", json!(null)),
            ("create.level", "9", json!(9)),
            ("create.solid", "yes", json!(true)),
            ("create.solid", "auto", json!(null)),
            ("create.volumeSize", "25MB", json!(25 << 20)),
            ("create.volumeSize", "none", json!(null)),
            ("create.method", "zstd", json!("zstd")),
            (
                "create.exclude",
                "*.log, node_modules",
                json!(["*.log", "node_modules"]),
            ),
            ("create.exclude", r#"["a,b"]"#, json!(["a,b"])),
            ("create.exclude", "", json!([])),
            ("threads", "auto", json!(0)),
            ("theme", "dark", json!("dark")),
            ("accent", "blue", json!("blue")),
            ("extract.closeWindow", "yes", json!(true)),
            ("autoPictures", "yes", json!(true)),
            ("language", "ko", json!("ko")),
            (
                "extract.destination",
                folder.to_str().unwrap(),
                json!({"kind": "folder", "path": folder}),
            ),
            ("extract.destination", "beside", json!({"kind": "beside"})),
            (
                "create.destination",
                folder.to_str().unwrap(),
                json!({"kind": "folder", "path": folder}),
            ),
            (
                "create.extra",
                "dictionary=64m, names=cp949",
                json!({"dictionary": "64m", "names": "cp949"}),
            ),
            (
                "create.extra",
                r#"{"split": "zip"}"#,
                json!({"split": "zip"}),
            ),
            ("create.extra", "auto", json!({})),
            ("extract.exclude", "*.url", json!(["*.url"])),
        ] {
            settings
                .set(key, text)
                .unwrap_or_else(|e| panic!("{key} {text}: {e}"));
            assert_eq!(settings.get(key).unwrap(), expected, "{key} {text}");
        }
        let before = settings.clone();
        for (key, text, hint) in [
            ("create.level", "10", "0 to 9"),
            ("create.level", "-1", "level"),
            ("create.volumeSize", "1K", "64 KB"),
            ("extract.folder", "sometimes", "`always`"),
            ("extract.conflicts", "fail", "`skip`"),
            ("extract.destination", "relative/path", "full path"),
            ("create.destination", "relative/path", "full path"),
            ("create.extra", "dictionary", "dictionary=64m"),
            ("extract.encoding", "klingon", "cp949"),
            ("language", "tlh", "en, "),
            ("remember", "maybe", "boolean"),
            ("extract", "{}", "no setting"),
            ("colour", "red", "no setting"),
        ] {
            let e = settings.set(key, text).unwrap_err().to_string();
            assert!(e.contains(hint), "{key} {text}: {e}");
        }
        assert_eq!(settings, before);
    }

    #[test]
    fn only_changes_are_written_and_foreign_ones_survive() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.json"),
            r#"{"future": {"x": 1}, "extract": {"folder": "never", "later": 2}}"#,
        )
        .unwrap();
        let (first, problems) = file(&dir).load();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(first.extract.folder, FolderMode::Never);
        let (second, _) = file(&dir).load();

        let mut changed = first.clone();
        changed.theme = Theme::Dark;
        file(&dir).save(&first, &changed).unwrap();
        // The other process does not know about the theme.
        let mut other = second.clone();
        other.create.options.level = 9;
        file(&dir).save(&second, &other).unwrap();

        let text = fs::read_to_string(dir.path().join("config.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({
                "future": {"x": 1},
                "theme": "dark",
                "extract": {"folder": "never", "later": 2},
                "create": {"level": 9},
            })
        );
        file(&dir).unset("create.level").unwrap();
        let (last, _) = file(&dir).load();
        assert_eq!(last.create.options.level, 5);
        assert_eq!(last.theme, Theme::Dark);
    }

    #[test]
    fn invalid_values_are_ignored_one_by_one() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.json"),
            r#"{"theme": "purple", "remember": false, "create": {"level": 77, "format": "7z"}}"#,
        )
        .unwrap();
        let (settings, problems) = file(&dir).load();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().all(|p| p.code == "setting_ignored"));
        assert!(!settings.remember);
        assert_eq!(settings.create.options.format, "7z");
        assert_eq!(settings.create.options.level, 5);
        // Nobody asked to change the file.
        assert!(dir.path().join("config.json").exists());
    }

    #[test]
    fn extraction_shortcuts_are_local_and_never_overwrite_automatically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = Settings {
            extract_presets: vec![ExtractPreset {
                name: "Books".into(),
                path: dir.path().join("books"),
                folder: FolderMode::Always,
                conflicts: ConflictPolicy::Rename,
            }],
            ..Settings::default()
        };
        settings.check().unwrap();
        settings.export(&path).unwrap();
        let exported = fs::read_to_string(&path).unwrap();
        assert!(!exported.contains(EXTRACT_PRESETS));
        let mut foreign = json!(settings);
        foreign["extractPresets"][0]["path"] = json!(dir.path().join("other"));
        fs::write(&path, foreign.to_string()).unwrap();
        assert_eq!(
            settings.import(&path).unwrap().extract_presets,
            settings.extract_presets
        );
        assert!(
            Settings::default()
                .import(&path)
                .unwrap()
                .extract_presets
                .is_empty()
        );
        settings.extract_presets[0].conflicts = ConflictPolicy::Overwrite;
        assert!(settings.check().is_err());
        settings.extract_presets[0].conflicts = ConflictPolicy::Ask;
        settings.extract_presets[0].path = "relative".into();
        assert!(settings.check().is_err());
    }

    #[test]
    fn settings_move_to_another_computer() {
        let dir = tempfile::tempdir().unwrap();
        let exported = dir.path().join("my settings.json");
        let mut settings = Settings {
            setup_done: true,
            theme: Theme::Dark,
            ..Settings::default()
        };
        settings.create.options.level = 9;
        settings.set("create.extra", "dictionary=64m").unwrap();
        settings.export(&exported).unwrap();
        let other = Settings::default().import(&exported).unwrap();
        assert!(!other.setup_done);
        assert_eq!(
            Settings {
                setup_done: true,
                ..other
            },
            settings
        );

        for (text, hint) in [
            ("theme = dark", "no JSON"),
            (r#"{"colour": "red"}"#, "no settings of Baby Deer"),
            ("[1, 2]", "no settings of Baby Deer"),
            (r#"{"theme": "dark", "create": {"level": 12}}"#, "0 to 9"),
        ] {
            fs::write(&exported, text).unwrap();
            let e = settings.import(&exported).unwrap_err();
            assert!(e.message().contains(hint), "{text}: {e}");
            assert_eq!(e.path(), Some(exported.as_path()));
            assert_eq!(fs::read_to_string(&exported).unwrap(), text);
        }
    }

    #[test]
    fn a_damaged_file_gives_the_defaults_and_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), "{\"theme\": \"da").unwrap();
        let (settings, problems) = file(&dir).load();
        assert_eq!(settings, Settings::default());
        assert_eq!(problems[0].code, "settings_damaged");
        assert!(dir.path().join("config.damaged.json").exists());
        assert!(file(&dir).load().1.is_empty());
    }
}
