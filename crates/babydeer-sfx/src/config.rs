//! What the creator of a self-extracting archive has chosen.
//!
//! It stands between the program and the archive. All numbers are little-endian:
//!
//! ```text
//! "BabyDeer SFX\r\n\x1a\n" | version: u32 = 1 | length: u32 | text | CRC-32: u32
//! ```
//!
//! The text is UTF-8 and consists of settings `name=value` that are separated by NUL
//! characters. Programs skip settings they do not know. The checksum covers everything
//! from the version to the end of the text. The archive follows at once, so programs
//! that know nothing about this block find it as well.

use babydeer_core::{
    Error, Result,
    sanitize::{Platform, sanitize},
    source::{SharedSource, SourceExt},
};

const MAGIC: &[u8; 16] = b"BabyDeer SFX\r\n\x1a\n";
const VERSION: u32 = 1;
/// In front of the text: magic, version, length.
const HEAD: usize = MAGIC.len() + 8;
/// Much more than anybody wants to read.
const MAX_TEXT: usize = 64 << 10;

/// Title, message and so on. Everything may be empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// Title of the window; empty for the name of the program.
    pub title: String,
    /// Shown before extracting.
    pub message: String,
    /// Suggested folder, see [`split_folder`]. Empty for the one the program is in.
    pub folder: String,
    /// Entry to start afterwards, exactly as it is called in the archive.
    pub run: Option<String>,
    /// Language of the program, for example `ko`. Usually it follows Windows.
    pub language: Option<String>,
}

/// Folders of the user and of the system that a suggestion may begin with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    Desktop,
    Documents,
    ProgramFiles,
    Temp,
}

const KNOWN_FOLDERS: [(&str, KnownFolder); 4] = [
    ("Desktop", KnownFolder::Desktop),
    ("Documents", KnownFolder::Documents),
    ("ProgramFiles", KnownFolder::ProgramFiles),
    ("Temp", KnownFolder::Temp),
];

/// `%Desktop%\Photos` → the desktop and `Photos`. Without a name between percent
/// signs, the rest is relative to the folder of the program.
pub fn split_folder(folder: &str) -> Result<(Option<KnownFolder>, &str)> {
    let Some(rest) = folder.strip_prefix('%') else {
        return Ok((None, folder));
    };
    let known = rest.split_once('%').and_then(|(name, rest)| {
        let is_it = |known: &&(&str, KnownFolder)| known.0.eq_ignore_ascii_case(name);
        let (_, known) = KNOWN_FOLDERS.iter().find(is_it)?;
        let rest = match rest.strip_prefix(['\\', '/']) {
            Some(rest) => rest,
            None if rest.is_empty() => rest,
            None => return None,
        };
        Some((Some(*known), rest))
    });
    known.ok_or_else(|| {
        let names = KNOWN_FOLDERS.map(|(name, _)| format!("%{name}%"));
        Error::invalid_argument(format!(
            "the folder {folder:?} may begin with {} only",
            names.join(", ")
        ))
    })
}

/// Whether this leads to a place below any folder it is added to. It does not with a drive,
/// a server or `..`, nor with a name that Windows takes for something else.
fn stays_inside(subfolder: &str) -> bool {
    let names = subfolder.replace('\\', "/");
    let names = names.strip_suffix('/').unwrap_or(&names);
    names.is_empty()
        || sanitize(names, Platform::Windows)
            .is_ok_and(|path| !path.changed() && path.components().join("/") == names)
}

impl Config {
    /// Complain about what could not work.
    pub fn check(&self) -> Result<()> {
        let texts = [
            ("title", self.title.as_str()),
            ("message", &self.message),
            ("folder", &self.folder),
            ("entry to start", self.run.as_deref().unwrap_or_default()),
        ];
        for (what, text) in texts {
            let allowed = |c: char| what == "message" && matches!(c, '\n' | '\r' | '\t');
            if text.chars().any(|c| c.is_control() && !allowed(c)) {
                return Err(Error::invalid_argument(format!(
                    "the {what} contains control characters"
                )));
            }
        }
        let (_, subfolder) = split_folder(&self.folder)?;
        if !stays_inside(subfolder) {
            return Err(Error::invalid_argument(format!(
                "the folder {:?} has to be a name beside the program, or behind something \
                 like %Desktop%",
                self.folder
            )));
        }
        if let Some(run) = &self.run
            && Launch::of(run).is_none()
        {
            return Err(Error::invalid_argument(format!(
                "only programs (.exe) and installers (.msi) can be started afterwards, not {run:?}"
            )));
        }
        Ok(())
    }

    /// The block to put between the program and the archive.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.check()?;
        let settings = [
            ("title", Some(self.title.as_str())),
            ("message", Some(&self.message)),
            ("folder", Some(&self.folder)),
            ("run", self.run.as_deref()),
            ("language", self.language.as_deref()),
        ];
        let settings = settings.iter().filter_map(|(name, value)| {
            let value = value.filter(|value| !value.is_empty())?;
            Some(format!("{name}={value}"))
        });
        let text = settings.collect::<Vec<_>>().join("\0");
        if text.len() > MAX_TEXT {
            return Err(Error::limit("title and message are too long"));
        }
        let mut block = MAGIC.to_vec();
        block.extend(VERSION.to_le_bytes());
        block.extend((text.len() as u32).to_le_bytes());
        block.extend(text.as_bytes());
        let checksum = crc32fast::hash(&block[MAGIC.len()..]);
        block.extend(checksum.to_le_bytes());
        Ok(block)
    }

    /// Read the block at `offset`. Returns where it ends as well, or `None` if there
    /// is something else.
    pub fn read(source: &SharedSource, offset: u64) -> Result<Option<(Config, u64)>> {
        let head = source.read_up_to_at(offset, HEAD)?;
        let Some((MAGIC, numbers)) = head.split_first_chunk() else {
            return Ok(None);
        };
        let damaged = || Error::corrupt("the settings of the program are damaged");
        let (version, len) = numbers.split_first_chunk::<4>().ok_or_else(damaged)?;
        let len = <[u8; 4]>::try_from(len).map_err(|_| damaged())?;
        let len = u32::from_le_bytes(len) as usize;
        if u32::from_le_bytes(*version) != VERSION {
            return Err(Error::unsupported_format(
                "the settings of the program are of a newer kind",
            ));
        }
        if len > MAX_TEXT {
            return Err(damaged());
        }
        let start = offset + MAGIC.len() as u64;
        let block = source.read_vec_at(start, 8 + len + 4)?;
        let (covered, checksum) = block.split_last_chunk::<4>().ok_or_else(damaged)?;
        if crc32fast::hash(covered) != u32::from_le_bytes(*checksum) {
            return Err(damaged());
        }
        let text = covered.get(8..).unwrap_or_default();
        let text = std::str::from_utf8(text).map_err(|_| damaged())?;
        let mut config = Config::default();
        for (name, value) in text.split('\0').filter_map(|s| s.split_once('=')) {
            let value = value.to_owned();
            match name {
                "title" => config.title = value,
                "message" => config.message = value,
                "folder" => config.folder = value,
                "run" => config.run = Some(value),
                "language" => config.language = Some(value),
                _ => {}
            }
        }
        config.check()?;
        Ok(Some((config, start + block.len() as u64)))
    }
}

/// How a file is started. Everything else would need the help of a shell, which decides
/// by itself what to do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    Program,
    /// By the Windows Installer.
    Installer,
}

impl Launch {
    pub fn of(name: &str) -> Option<Launch> {
        let (_, extension) = name.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "exe" => Some(Launch::Program),
            "msi" => Some(Launch::Installer),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn sample() -> Config {
        Config {
            title: "사진 = 2026".into(),
            message: "Hello!\nTwo lines".into(),
            folder: "%Desktop%\\Photos".into(),
            run: Some("app/setup.exe".into()),
            language: None,
        }
    }

    fn read(data: Vec<u8>, offset: u64) -> Result<Option<(Config, u64)>> {
        Config::read(&(Arc::new(data) as SharedSource), offset)
    }

    #[test]
    fn settings_come_back() {
        for config in [sample(), Config::default()] {
            let block = config.to_bytes().unwrap();
            let end = 7 + block.len() as u64;
            let file = [b"program", &*block, b"PK\x03\x04"].concat();
            assert_eq!(read(file, 7).unwrap(), Some((config, end)));
        }
        assert_eq!(read(b"programPK\x03\x04".to_vec(), 7).unwrap(), None);
        assert_eq!(read(Vec::new(), 7).unwrap(), None);
    }

    #[test]
    fn damage_is_noticed() {
        let block = sample().to_bytes().unwrap();
        for at in MAGIC.len()..block.len() {
            let mut damaged = block.clone();
            damaged[at] ^= 0x41;
            assert!(read(damaged, 0).is_err(), "byte {at}");
        }
        for len in MAGIC.len()..block.len() {
            assert!(read(block[..len].to_vec(), 0).is_err(), "cut off at {len}");
        }
    }

    #[test]
    fn unknown_settings_are_skipped() {
        let mut block = MAGIC.to_vec();
        let text = b"colour=blue\0title=A";
        block.extend(VERSION.to_le_bytes());
        block.extend((text.len() as u32).to_le_bytes());
        block.extend(text);
        block.extend(crc32fast::hash(&block[MAGIC.len()..]).to_le_bytes());
        assert_eq!(read(block, 0).unwrap().unwrap().0.title, "A");
    }

    #[test]
    fn folders_begin_with_a_known_one() {
        let split = |folder| split_folder(folder).ok();
        assert_eq!(split(""), Some((None, "")));
        assert_eq!(split("Photos"), Some((None, "Photos")));
        assert_eq!(split("%Temp%"), Some((Some(KnownFolder::Temp), "")));
        assert_eq!(
            split("%programfiles%\\a\\b"),
            Some((Some(KnownFolder::ProgramFiles), "a\\b"))
        );
        for wrong in ["%Windows%\\a", "%Temp", "%Temp%a", "%"] {
            assert_eq!(split(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn what_could_not_work_is_refused() {
        let wrong = [
            Config {
                title: "a\0run=b.exe".into(),
                ..sample()
            },
            Config {
                title: "a\nb".into(),
                ..sample()
            },
            Config {
                message: "PK\x03\x04".into(),
                ..sample()
            },
            Config {
                run: Some("start.bat".into()),
                ..sample()
            },
            Config {
                message: "x".repeat(MAX_TEXT),
                ..sample()
            },
        ];
        for config in wrong {
            assert!(config.to_bytes().is_err());
        }
        let with_folder = |folder: &str| Config {
            folder: folder.into(),
            ..sample()
        };
        for folder in ["", "a", "%Temp%\\", "%Desktop%\\a b/c\\"] {
            assert!(with_folder(folder).to_bytes().is_ok(), "{folder}");
        }
        for folder in [
            "%Desktop%\\..\\x",
            "%Desktop%\\C:\\Windows",
            "C:\\Windows",
            "a\\C:\\b",
            "C:",
            "\\\\server\\share",
            "/etc",
            "a:b",
            "a\\.. \\b",
            ".. ",
            "a.",
            "CON",
        ] {
            assert!(with_folder(folder).to_bytes().is_err(), "{folder}");
        }
    }
}
