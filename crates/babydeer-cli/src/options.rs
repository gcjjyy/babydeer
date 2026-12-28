//! Options that several commands have in common.
//!
//! The comments become the help text and the descriptions in the schema.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    path::{Path, PathBuf},
    str::FromStr,
};

use babydeer_app::{
    jobs::{Access, Ask, NewPassword},
    options::{ConflictPolicy, SelfExtractor},
    parse_size,
    text::decode,
};
use babydeer_core::{Error, Limits, Password};
use clap::{Args, ValueEnum};

use crate::{
    env::{Env, is_dash},
    outcome::Notice,
};

/// A number of bytes, also with a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size(pub u64);

impl FromStr for Size {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        parse_size(text)
            .map(Size)
            .map_err(|e| e.message().to_owned())
    }
}

#[derive(Debug, Clone, Args)]
pub struct OutputLimits {
    /// Stop when the files together get larger than this
    #[arg(long, value_name = "SIZE")]
    pub max_size: Option<Size>,
    /// Stop when there are more files than this
    #[arg(long, value_name = "N")]
    pub max_files: Option<u64>,
}

impl OutputLimits {
    pub fn apply(&self, limits: &mut Limits) {
        if let Some(Size(max)) = self.max_size {
            limits.max_total_bytes = Some(max);
            // An explicit byte limit replaces the default compression ratio check.
            limits.max_ratio = None;
        }
        if let Some(max) = self.max_files {
            limits.max_entries = Some(max);
        }
    }
}

/// `yes` or `no`.
pub fn yes_no() -> impl clap::builder::TypedValueParser<Value = bool> {
    use clap::builder::{PossibleValuesParser, TypedValueParser};
    PossibleValuesParser::new(["yes", "no"]).map(|value| value == "yes")
}

#[derive(Debug, Clone, Default, Args)]
#[group(id = "password_source", multiple = false)]
pub struct PasswordOptions {
    /// Password. Other programs can see it while the command runs; prefer one of the others
    #[arg(short, long, value_name = "TEXT", help_heading = "Password")]
    pub password: Option<String>,
    /// Read the password from the first line of standard input
    #[arg(long, help_heading = "Password")]
    pub password_stdin: bool,
    /// Read the password from this environment variable
    #[arg(long, value_name = "NAME", help_heading = "Password")]
    pub password_env: Option<String>,
    /// Read the password from the first line of this file
    #[arg(long, value_name = "FILE", help_heading = "Password")]
    pub password_file: Option<PathBuf>,
}

impl PasswordOptions {
    /// The password, wherever it comes from.
    pub fn read(&self, env: &Env) -> Result<Option<Password>, Notice> {
        if self.password_stdin {
            return password(env.stdin.line()?).map(Some);
        }
        let PasswordOptions {
            password: text,
            password_env: name,
            password_file: file,
            ..
        } = self;
        find_password(text.as_ref(), name.as_ref(), file.as_ref())
    }
}

fn password(text: String) -> Result<Password, Notice> {
    if text.is_empty() {
        return Err(Notice::usage("the password is empty"));
    }
    Ok(Password::new(text))
}

fn find_password(
    text: Option<&String>,
    name: Option<&String>,
    file: Option<&PathBuf>,
) -> Result<Option<Password>, Notice> {
    if let Some(text) = text {
        return password(text.clone()).map(Some);
    }
    if let Some(name) = name {
        let missing = || Notice::usage(format!("the environment variable {name:?} is not set"));
        return password(std::env::var(name).map_err(|_| missing())?).map(Some);
    }
    if let Some(path) = file {
        let file = File::open(path).map_err(|e| Error::from(e).with_path(path))?;
        return password(crate::env::first_line(file)?).map(Some);
    }
    Ok(None)
}

/// The password of an archive that is being created.
#[derive(Debug, Clone, Default, Args)]
pub struct EncryptionOptions {
    #[command(flatten)]
    pub password: PasswordOptions,
    /// Ask for the password
    #[arg(long, group = "password_source", help_heading = "Password")]
    pub ask_password: bool,
}

impl EncryptionOptions {
    pub fn read(&self, env: &Env) -> Result<Option<Password>, Notice> {
        if self.ask_password {
            return env.ask_new_password().map(Some);
        }
        self.password.read(env)
    }
}

/// Another password for an archive that is being repacked.
#[derive(Debug, Clone, Default, Args)]
#[group(id = "new_password_source", multiple = false)]
pub struct NewPasswordOptions {
    /// Password for the new archive; '' removes it. Other programs can see it while the command runs
    #[arg(long, value_name = "TEXT", help_heading = "Password")]
    pub new_password: Option<String>,
    /// Read the new password from this environment variable
    #[arg(long, value_name = "NAME", help_heading = "Password")]
    pub new_password_env: Option<String>,
    /// Read the new password from the first line of this file
    #[arg(long, value_name = "FILE", help_heading = "Password")]
    pub new_password_file: Option<PathBuf>,
    /// Ask for the new password
    #[arg(long, help_heading = "Password")]
    pub ask_new_password: bool,
}

impl NewPasswordOptions {
    pub fn read(&self, env: &Env) -> Result<NewPassword, Notice> {
        if self.ask_new_password {
            return env.ask_new_password().map(NewPassword::Set);
        }
        let NewPasswordOptions {
            new_password: text,
            new_password_env: name,
            new_password_file: file,
            ..
        } = self;
        if text.as_deref() == Some("") {
            return Ok(NewPassword::Remove);
        }
        let found = find_password(text.as_ref(), name.as_ref(), file.as_ref())?;
        Ok(found.map_or(NewPassword::Keep, NewPassword::Set))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OnEncrypted {
    /// Ask for the password. Default at a terminal
    Ask,
    /// Report an error. Default otherwise
    Fail,
    /// Leave encrypted files and archives out
    Skip,
}

/// Programs that extract themselves.
#[derive(Debug, Clone, Default, Args)]
pub struct SfxOptions {
    /// Make a self-extracting Windows program
    #[arg(long)]
    pub sfx: bool,
    /// Title of the self-extracting program. Default is its name
    #[arg(long, value_name = "TEXT", requires = "sfx")]
    pub sfx_title: Option<String>,
    /// What the self-extracting program says before it begins
    #[arg(long, value_name = "TEXT", requires = "sfx")]
    pub sfx_message: Option<String>,
    /// Folder it suggests, e.g. '%Desktop%\Photos'. Default is beside the program
    #[arg(long, value_name = "PATH", requires = "sfx")]
    pub sfx_folder: Option<String>,
    /// Program (.exe) or installer (.msi) in the archive to start afterwards
    #[arg(long, value_name = "ENTRY", requires = "sfx")]
    pub sfx_run: Option<String>,
}

impl SfxOptions {
    /// Format when only the name of the program is given. Nobody needs another program to
    /// open the archive, so it can be the one that compresses best.
    pub const DEFAULT_FORMAT: &str = "7z";

    pub fn read(&self) -> Option<SelfExtractor> {
        self.sfx.then(|| SelfExtractor {
            title: self.sfx_title.clone().unwrap_or_default(),
            message: self.sfx_message.clone().unwrap_or_default(),
            folder: self.sfx_folder.clone().unwrap_or_default(),
            run: self.sfx_run.clone(),
        })
    }

    /// Windows does not start anything else.
    pub fn check_name(&self, output: &Path) -> Result<(), Notice> {
        let extension = output.extension().unwrap_or_default();
        if !self.sfx || extension.eq_ignore_ascii_case("exe") {
            return Ok(());
        }
        let e = "the name of a self-extracting program must end in .exe";
        Err(Notice::usage(e).at(output))
    }
}

/// How to get into archives.
#[derive(Debug, Clone, Default, Args)]
pub struct OpenOptions {
    #[command(flatten)]
    pub password: PasswordOptions,
    /// Also try the passwords saved in Baby Deer. Default at a terminal
    #[arg(long, help_heading = "Password")]
    pub saved_passwords: bool,
    /// What to do if a password is missing
    #[arg(long, value_name = "WHAT", help_heading = "Password")]
    pub on_encrypted: Option<OnEncrypted>,
    /// Encoding of file names in old archives, e.g. cp949, shift_jis or gbk. Detected if not given
    #[arg(long, value_name = "NAME")]
    pub encoding: Option<String>,
}

impl OpenOptions {
    pub fn access(&self, env: &Env) -> Result<Access, Notice> {
        let password = self.password.read(env)?;
        let at_terminal = env.person.is_some();
        let saved_by_default = || at_terminal && env.app.settings().0.use_saved_passwords;
        Ok(Access {
            passwords: password.into_iter().collect(),
            check_passwords: false,
            use_saved: self.saved_passwords || saved_by_default(),
            ask: match self.on_encrypted {
                Some(OnEncrypted::Fail | OnEncrypted::Skip) => Ask::Never,
                Some(OnEncrypted::Ask) | None => Ask::IfNoneGiven,
            },
            leave_out_encrypted: self.on_encrypted == Some(OnEncrypted::Skip),
            encoding: self.encoding.clone(),
        })
    }
}

/// How to compress.
#[derive(Debug, Clone, Default, Args)]
pub struct CompressionOptions {
    /// 0 stores without compression, 1 is fastest, 9 smallest [default: 5]
    #[arg(short, long, value_name = "0-9", value_parser = clap::value_parser!(u8).range(0..=9), help_heading = "Compression")]
    pub level: Option<u8>,
    /// Compression method, e.g. zstd for ZIPX. See `babydeer formats`
    #[arg(short, long, value_name = "ID", help_heading = "Compression")]
    pub method: Option<String>,
    /// Compress files as one block: smaller, but slower to open single files
    #[arg(long, value_name = "yes|no", value_parser = yes_no(), help_heading = "Compression")]
    pub solid: Option<bool>,
    /// Cipher, e.g. aes256. Used together with a password
    #[arg(long, value_name = "ID", help_heading = "Compression")]
    pub encryption: Option<String>,
    /// Expert option of the format, e.g. dictionary=64M. Can be repeated
    #[arg(long, value_name = "KEY=VALUE", help_heading = "Compression")]
    pub set: Vec<String>,
}

impl CompressionOptions {
    pub fn extra(&self) -> Result<BTreeMap<String, String>, Notice> {
        let pairs = self.set.iter().map(|pair| {
            let (key, value) = pair
                .split_once('=')
                .ok_or_else(|| Notice::usage(format!("{pair:?} is not of the form KEY=VALUE")))?;
            Ok((key.trim().to_owned(), value.trim().to_owned()))
        });
        pairs.collect()
    }

    /// Whether anything is asked for that needs the data to be compressed anew.
    pub fn is_given(&self) -> bool {
        self.level.is_some()
            || self.method.is_some()
            || self.solid.is_some()
            || !self.set.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OnConflict {
    /// Ask for each file. Default at a terminal
    Ask,
    /// Keep both, the new file gets a number
    Rename,
    /// Replace existing files
    Overwrite,
    /// Replace only files older than the new ones
    Newer,
    /// Replace only files newer than the new ones
    Older,
    /// Keep existing files
    Skip,
    /// Report an error before anything is written. Default otherwise
    Fail,
}

impl OnConflict {
    pub fn policy(this: Option<Self>) -> ConflictPolicy {
        match this {
            None | Some(OnConflict::Ask) => ConflictPolicy::Ask,
            Some(OnConflict::Rename) => ConflictPolicy::Rename,
            Some(OnConflict::Overwrite) => ConflictPolicy::Overwrite,
            Some(OnConflict::Newer) => ConflictPolicy::Newer,
            Some(OnConflict::Older) => ConflictPolicy::Older,
            Some(OnConflict::Skip) => ConflictPolicy::Skip,
            Some(OnConflict::Fail) => ConflictPolicy::Fail,
        }
    }
}

/// The same for a new archive. There is only this one file, and leaving it out would leave
/// nothing to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OnExisting {
    /// Ask what to do. Default at a terminal
    Ask,
    /// Keep both, the new archive gets a number
    Rename,
    /// Replace the existing archive
    Overwrite,
    /// Report an error before anything is written. Default otherwise
    Fail,
}

impl OnExisting {
    pub fn policy(this: Option<Self>) -> ConflictPolicy {
        match this {
            None | Some(OnExisting::Ask) => ConflictPolicy::Ask,
            Some(OnExisting::Rename) => ConflictPolicy::Rename,
            Some(OnExisting::Overwrite) => ConflictPolicy::Overwrite,
            Some(OnExisting::Fail) => ConflictPolicy::Fail,
        }
    }
}

/// Entries named in a list, because there are too many for a command line.
#[derive(Debug, Clone, Default, Args)]
pub struct EntryList {
    /// Take more entries from this list, one per line, or - for standard input
    #[arg(long, value_name = "LIST")]
    pub entries_from: Option<PathBuf>,
    /// The names in the list end with a NUL character instead of a new line
    #[arg(short = '0', long, requires = "entries_from")]
    pub null: bool,
}

impl EntryList {
    pub fn read(&self, env: &Env) -> Result<Vec<String>, Notice> {
        let Some(list) = &self.entries_from else {
            return Ok(Vec::new());
        };
        let names = names_from(list, self.null, env)?;
        let names = names.into_iter().map(OsString::into_string);
        let names: Result<_, _> = names.collect();
        names.map_err(|_| Notice::usage("the list is not in UTF-8").at(list))
    }
}

/// The names in a list, which has to have some: no entries at all would mean the whole
/// archive.
pub fn names_from(list: &Path, null: bool, env: &Env) -> Result<Vec<OsString>, Notice> {
    let mut bytes = if is_dash(list) {
        env.stdin.bytes()?
    } else {
        std::fs::read(list).map_err(|e| Error::from(e).with_path(list))?
    };
    let is_utf8 = std::str::from_utf8(&bytes).is_ok();
    if (cfg!(windows) || bytes.starts_with(b"\xff\xfe"))
        && !is_utf8
        && let Some(found) = decode(&bytes, None)
    {
        // Windows PowerShell writes UTF-16.
        bytes = found.text.into_bytes();
    }
    let bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&bytes);
    let end = if null { b'\0' } else { b'\n' };
    let names = bytes.split(|b| *b == end);
    let names = names.map(|name| match name {
        [name @ .., b'\r'] if !null => name,
        name => name,
    });
    let names: Vec<_> = names.filter(|n| !n.is_empty()).map(name_of).collect();
    if names.is_empty() {
        return Err(Notice::usage("the list is empty").at(list));
    }
    Ok(names)
}

/// Names on Unix need not be text.
#[cfg(unix)]
fn name_of(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes.to_vec())
}

#[cfg(not(unix))]
fn name_of(bytes: &[u8]) -> OsString {
    String::from_utf8_lossy(bytes).into_owned().into()
}

/// A text file somebody has written, in whatever encoding: Windows PowerShell writes
/// UTF-16.
pub fn read_text(path: &Path) -> Result<String, Notice> {
    let bytes = std::fs::read(path).map_err(|e| Error::from(e).with_path(path))?;
    let text = decode(&bytes, None);
    let text = text.ok_or_else(|| Notice::usage("the file does not contain text").at(path))?;
    Ok(text.text)
}

/// Read a list of patterns from files: one per line, `#` begins a comment.
pub fn patterns_from(files: &[PathBuf]) -> Result<Vec<String>, Notice> {
    let mut patterns = Vec::new();
    for path in files {
        let text = read_text(path)?;
        let lines = text.trim_start_matches('\u{feff}').lines().map(str::trim);
        patterns.extend(
            lines
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(str::to_owned),
        );
    }
    Ok(patterns)
}
