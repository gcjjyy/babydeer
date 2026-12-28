//! What the script says about files and their names.

use std::collections::HashMap;

use babydeer_core::{Ctx, Error, Result};

use crate::fields::Fields;

const CREATE_FOLDER: u32 = 11;
const UNPACK_FILE: u32 = 20;
const SET_VARIABLE: u32 = 25;
const WRITE_UNINSTALLER: u32 = 62;
/// Jim Park added two to four instructions before it, depending on the version.
const PARK_WRITE_UNINSTALLER: std::ops::RangeInclusive<u32> = 64..=66;

const INSTRUCTION_LEN: usize = 28;

const INSTDIR: u16 = 21;
const OUTDIR: u16 = 22;
/// Where `File /r` keeps `$OUTDIR` for the time being. The number changed in version 2.26,
/// where the other one is never set.
const SAVED_OUTDIR: [u32; 2] = [29, 31];

/// NSIS does not allow more than 1024 characters, special editions 8192. Names can contain the
/// one before, so that without a limit their length could double with each instruction.
const MAX_NAME: usize = 8192;
/// For all names together, including those of folders and of files that occur again. A script
/// takes up very little space in packed form, but every instruction can make a long name.
const MAX_NAMES: usize = 256 << 20;

const VARIABLES: [&str; 32] = [
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "R0",
    "R1",
    "R2",
    "R3",
    "R4",
    "R5",
    "R6",
    "R7",
    "R8",
    "R9",
    "CMDLINE",
    "INSTDIR",
    "OUTDIR",
    "EXEDIR",
    "LANGUAGE",
    "TEMP",
    "PLUGINSDIR",
    "EXEPATH",
    "EXEFILE",
    "HWNDPARENT",
    "_CLICK",
    "_OUTDIR",
];

/// What a file consists of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Content {
    Item(u32),
    /// Position of the icons, and their length.
    Uninstaller(u32, u32),
}

/// A file that the installer creates.
#[derive(Debug)]
pub(super) struct File {
    /// In UTF-8, or in an unknown code page.
    pub name: Vec<u8>,
    pub content: Content,
    /// As in Windows, 0 if it is not known.
    pub time: u64,
}

/// How strings are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    Ansi2,
    Ansi3,
    Unicode,
    Park,
}

/// A special character.
enum Special {
    Text,
    Folder,
    Variable,
    Escape,
}

impl Dialect {
    fn of(strings: &[u8]) -> Dialect {
        if strings.starts_with(&[0, 0]) {
            let units = strings.as_chunks::<2>().0.iter();
            let is_special = |unit| (0xe000..=0xe003).contains(&unit);
            let mut units = units.map(|unit| u16::from_le_bytes(*unit));
            return match units.any(is_special) {
                true => Dialect::Park,
                false => Dialect::Unicode,
            };
        }
        // Nearly every script has a variable, and nobody has this character in a text.
        let is_variable = |bytes: &[u8]| matches!(bytes, [3, 0x80..=0xff, 0x80..=0xff]);
        match strings.windows(3).any(is_variable) {
            true => Dialect::Ansi3,
            false => Dialect::Ansi2,
        }
    }

    pub fn is_unicode(self) -> bool {
        matches!(self, Dialect::Unicode | Dialect::Park)
    }

    pub fn name(self) -> &'static str {
        match self {
            Dialect::Ansi2 => "NSIS 2",
            Dialect::Ansi3 => "NSIS 3",
            Dialect::Unicode => "NSIS 3 Unicode",
            Dialect::Park => "NSIS 2 Unicode",
        }
    }

    fn special(self, unit: u16) -> Option<Special> {
        // From here on in this order.
        let number = match self {
            Dialect::Ansi2 => 0xff_u16.checked_sub(unit),
            Dialect::Park => 0xe003_u16.checked_sub(unit),
            Dialect::Ansi3 | Dialect::Unicode => unit.checked_sub(1),
        };
        match number? {
            0 => Some(Special::Text),
            1 => Some(Special::Folder),
            2 => Some(Special::Variable),
            3 => Some(Special::Escape),
            _ => None,
        }
    }

    fn write_uninstaller(self, instruction: u32) -> bool {
        match self {
            Dialect::Park => PARK_WRITE_UNINSTALLER.contains(&instruction),
            _ => instruction == WRITE_UNINSTALLER,
        }
    }
}

/// A script that has been taken apart.
pub(super) struct Script {
    pub dialect: Dialect,
    pub files: Vec<File>,
}

impl Script {
    pub fn parse(script: &[u8], ctx: &Ctx) -> Result<Script> {
        let blocks = blocks(script).ok_or_else(|| {
            Error::unsupported_format("the script of the installer is of an unknown version")
        })?;
        let dialect = Dialect::of(blocks.strings);
        let mut names = Names {
            strings: blocks.strings,
            dialect,
            folder: b"$INSTDIR".to_vec(),
            saved: b"$INSTDIR".to_vec(),
        };
        let mut files = Vec::new();
        let mut known = HashMap::new();
        let mut total = 0;
        let mut count = |name: &[u8]| {
            total += name.len();
            match total > MAX_NAMES {
                true => Err(Error::limit("the names in the installer are too long")),
                false => Ok(()),
            }
        };
        for instruction in blocks.instructions.as_chunks::<INSTRUCTION_LEN>().0 {
            ctx.check_cancelled()?;
            let mut fields = Fields(instruction);
            let mut next = || fields.u32().unwrap_or(0);
            let (what, a, b, c, d, e) = (next(), next(), next(), next(), next(), next());
            let (content, name, time) = match what {
                CREATE_FOLDER if b != 0 => {
                    let folder = names.path(a);
                    count(&folder)?;
                    names.folder = folder;
                    continue;
                }
                SET_VARIABLE if SAVED_OUTDIR.contains(&a) && c == 0 && d == 0 => {
                    if names.is_outdir(b) {
                        names.saved = names.folder.clone();
                    }
                    continue;
                }
                UNPACK_FILE => {
                    let time = u64::from(e) << 32 | u64::from(d);
                    let is_known = e != 0 && e != u32::MAX;
                    (
                        Content::Item(c),
                        names.path(b),
                        if is_known { time } else { 0 },
                    )
                }
                _ if dialect.write_uninstaller(what) => {
                    let name = names.path(a);
                    // Other instructions may have this number, see above.
                    if !name.to_ascii_lowercase().ends_with(b".exe") {
                        continue;
                    }
                    (Content::Uninstaller(b, c), name, 0)
                }
                _ => continue,
            };
            count(&name)?;
            // The same file can be necessary at several places in the script.
            if known.insert((name.clone(), content), ()).is_some() {
                continue;
            }
            files.push(File {
                name,
                content,
                time,
            });
            ctx.limits().check_entries(files.len() as u64)?;
        }
        Ok(Script { dialect, files })
    }
}

struct Blocks<'a> {
    instructions: &'a [u8],
    strings: &'a [u8],
}

/// Find the tables that are needed.
fn blocks(script: &[u8]) -> Option<Blocks<'_>> {
    [false, true].into_iter().find_map(|is_64_bit| {
        let mut fields = Fields(script);
        fields.u32()?;
        let mut block = || {
            let at = match is_64_bit {
                true => usize::try_from(fields.u64()?).ok()?,
                false => fields.u32()? as usize,
            };
            Some((at, fields.u32()? as usize))
        };
        let (pages, _) = block()?;
        let (sections, _) = block()?;
        let (instructions, count) = block()?;
        let (strings, _) = block()?;
        let (languages, _) = block()?;
        let end = instructions.checked_add(count.checked_mul(INSTRUCTION_LEN)?)?;
        if pages > sections || sections > instructions || end > strings {
            return None;
        }
        Some(Blocks {
            instructions: script.get(instructions..end)?,
            strings: script.get(strings..languages)?,
        })
    })
}

struct Names<'a> {
    strings: &'a [u8],
    dialect: Dialect,
    /// `$OUTDIR` at this place of the script.
    folder: Vec<u8>,
    saved: Vec<u8>,
}

impl Names<'_> {
    /// Character number `index` of the strings. The end counts as a zero.
    fn unit(&self, index: usize) -> u16 {
        let unit = match self.dialect.is_unicode() {
            true => self.strings.as_chunks::<2>().0.get(index).copied(),
            false => self.strings.get(index).map(|byte| [*byte, 0]),
        };
        unit.map_or(0, u16::from_le_bytes)
    }

    /// The two bytes behind a special character, and how many characters they are.
    fn number(&self, index: usize) -> ([u8; 2], usize) {
        match self.dialect.is_unicode() {
            true => (self.unit(index).to_le_bytes(), 1),
            false => {
                let bytes = [index, index + 1].map(|index| self.unit(index).to_le_bytes()[0]);
                (bytes, 2)
            }
        }
    }

    /// Whether the string is just `$OUTDIR`.
    fn is_outdir(&self, index: u32) -> bool {
        let index = index as usize;
        let special = self.dialect.special(self.unit(index));
        let (bytes, len) = self.number(index + 1);
        matches!(special, Some(Special::Variable))
            && number(bytes) == OUTDIR
            && self.unit(index + 1 + len) == 0
    }

    /// Where a file or folder with this name is.
    fn path(&self, index: u32) -> Vec<u8> {
        // Strings that depend on the language have negative numbers.
        if index > i32::MAX as u32 {
            return self.join(format!("$(LSTR_{})", u32::MAX - index).into_bytes());
        }
        let (text, is_absolute) = self.text(index as usize);
        match is_absolute {
            true => text,
            false => self.join(text),
        }
    }

    fn join(&self, name: Vec<u8>) -> Vec<u8> {
        let mut path = self.folder.clone();
        if !path.ends_with(b"\\") {
            path.push(b'\\');
        }
        path.extend(name);
        path.truncate(MAX_NAME);
        path
    }

    /// A string, and whether it is a complete path.
    fn text(&self, start: usize) -> (Vec<u8>, bool) {
        let mut text = Vec::new();
        let mut units = Vec::new();
        let mut index = start;
        let first = self.dialect.special(self.unit(start));
        while text.len() + units.len() < MAX_NAME {
            let unit = self.unit(index);
            index += 1;
            if unit == 0 {
                break;
            }
            let special = match self.dialect.special(unit) {
                None => {
                    units.push(unit);
                    continue;
                }
                Some(Special::Escape) => {
                    units.push(self.unit(index));
                    index += 1;
                    continue;
                }
                Some(special) => special,
            };
            self.flush(&mut units, &mut text);
            let (bytes, len) = self.number(index);
            index += len;
            match special {
                Special::Folder => self.folder(bytes, &mut text),
                Special::Variable => self.variable(number(bytes), &mut text),
                _ => text.extend(format!("$(LSTR_{})", number(bytes)).into_bytes()),
            }
        }
        self.flush(&mut units, &mut text);
        text.truncate(MAX_NAME);
        let is_absolute = matches!(first, Some(Special::Folder | Special::Variable))
            || matches!(&text[..], [b'\\', b'\\', ..] | [_, b':', ..]);
        (text, is_absolute)
    }

    /// Ordinary characters.
    fn flush(&self, units: &mut Vec<u16>, text: &mut Vec<u8>) {
        match self.dialect.is_unicode() {
            true => text.extend(String::from_utf16_lossy(units).into_bytes()),
            false => text.extend(units.iter().map(|unit| unit.to_le_bytes()[0])),
        }
        units.clear();
    }

    fn variable(&self, number: u16, text: &mut Vec<u8>) {
        match (number, VARIABLES.get(usize::from(number))) {
            (OUTDIR, _) => text.extend(&self.folder),
            (INSTDIR, _) => text.extend(b"$INSTDIR"),
            (number, _) if SAVED_OUTDIR.contains(&number.into()) => text.extend(&self.saved),
            (_, Some(name)) => text.extend(format!("${name}").into_bytes()),
            // Those that the script declares have no names any more.
            (number, None) => {
                let number = usize::from(number) - VARIABLES.len();
                text.extend(format!("$_{number}_").into_bytes());
            }
        }
    }

    /// A folder of Windows, by its numbers for the current user and for all users.
    fn folder(&self, [user, all]: [u8; 2], text: &mut Vec<u8>) {
        if user & 0x80 != 0 {
            // The rest is the place of a name in the registry.
            let (name, _) = match user & 0x3f {
                index if index != 0 => self.plain(index.into()),
                _ => Default::default(),
            };
            let name = match &name[..] {
                b"ProgramFilesDir" => "$PROGRAMFILES",
                b"CommonFilesDir" => "$COMMONFILES",
                _ => "$FOLDER",
            };
            text.extend(name.as_bytes());
            if user & 0x40 != 0 {
                text.extend(b"64");
            }
            return;
        }
        let name = match (user, all) {
            // The only case where the numbers have nothing to do with each other.
            (_, 0x1a) if user == 0x1a => "$QUICKLAUNCH",
            _ => match user {
                0x02 => "$SMPROGRAMS",
                0x05 => "$DOCUMENTS",
                0x06 => "$FAVORITES",
                0x07 => "$SMSTARTUP",
                0x08 => "$RECENT",
                0x09 => "$SENDTO",
                0x0b => "$STARTMENU",
                0x0d => "$MUSIC",
                0x0e => "$VIDEOS",
                0x10 => "$DESKTOP",
                0x13 => "$NETHOOD",
                0x14 => "$FONTS",
                0x15 => "$TEMPLATES",
                0x1a | 0x23 => "$APPDATA",
                0x1b => "$PRINTHOOD",
                0x1c => "$LOCALAPPDATA",
                0x20 => "$INTERNET_CACHE",
                0x21 => "$COOKIES",
                0x22 => "$HISTORY",
                0x24 => "$WINDIR",
                0x25 => "$SYSDIR",
                0x26 => "$PROGRAMFILES",
                0x27 => "$PICTURES",
                0x28 => "$PROFILE",
                0x2b => "$COMMONFILES",
                0x30 => "$ADMINTOOLS",
                0x38 => "$RESOURCES",
                0x39 => "$RESOURCES_LOCALIZED",
                0x3b => "$CDBURN_AREA",
                _ => {
                    text.extend(format!("$SHELL_{user}").into_bytes());
                    return;
                }
            },
        };
        text.extend(name.as_bytes());
    }

    /// A string without anything special in it.
    fn plain(&self, start: usize) -> (Vec<u8>, usize) {
        let units = (start..).map(|index| self.unit(index));
        let mut units: Vec<u16> = units.take_while(|unit| *unit != 0).take(64).collect();
        let len = units.len();
        let mut text = Vec::new();
        self.flush(&mut units, &mut text);
        (text, len)
    }
}

/// The number behind a special character.
fn number([low, high]: [u8; 2]) -> u16 {
    u16::from(high & 0x7f) << 7 | u16::from(low & 0x7f)
}
