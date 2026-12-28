//! The names of the volumes of compressed images.

use std::path::{Path, PathBuf};

use babydeer_core::{
    Error, ErrorCode, Result,
    format::Input,
    source::{FileSource, SharedSource, SourceExt},
};

/// How a program names the volumes: `x.part01.isz`, `x.part02.isz` and so on, or `x.isz`,
/// `x.i01`, `x.i02`.
pub(super) struct Names {
    /// The extension of the first volume, in the first way that of all volumes.
    pub extension: &'static str,
    /// What precedes the number in the extension of a later volume.
    pub letter: char,
    /// The number of the second volume then.
    pub second: usize,
}

impl Names {
    /// The name of a volume, beginning with 1 for the second one.
    fn later(&self, first: &Path, index: usize) -> PathBuf {
        let number = (index - 1).saturating_add(self.second);
        self.numbered(first, index + 1)
            .unwrap_or_else(|| with_extension(first, &format!("{}{number:02}", self.letter)))
    }

    /// The first volume to open instead of a later one.
    pub fn first(&self, later: &Path) -> Option<PathBuf> {
        let first = self.numbered(later, 1);
        let first = first.unwrap_or_else(|| with_extension(later, self.extension));
        first.is_file().then_some(first)
    }

    /// `x.part02.isz` instead of `x.part01.isz`, with as many digits as there were.
    fn numbered(&self, path: &Path, number: usize) -> Option<PathBuf> {
        let name = path.file_name()?.to_str()?;
        let (stem, extension) = name.rsplit_once('.')?;
        let start = stem.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = stem.len() - start.len();
        let is_numbered = extension.eq_ignore_ascii_case(self.extension)
            && start.to_ascii_lowercase().ends_with(".part")
            && (1..10).contains(&digits);
        is_numbered.then(|| path.with_file_name(format!("{start}{number:0digits$}.{extension}")))
    }

    /// The volume with this index next to the first one. `is_right` decides about its first
    /// `head_len` bytes.
    pub fn open(
        &self,
        input: &Input,
        index: usize,
        head_len: usize,
        is_right: impl Fn(&[u8]) -> bool,
    ) -> Result<(PathBuf, SharedSource)> {
        let first = input.path.as_deref();
        let path = self.later(first.unwrap_or(Path::new(&input.name)), index);
        if first.is_some() && path.is_file() {
            let file = FileSource::shared(&path)?;
            if is_right(&file.read_up_to_at(0, head_len)?) {
                return Ok((path, file));
            }
        }
        let name = path.file_name().unwrap_or_default().display();
        let error = format!("the volume {name} is missing");
        Err(Error::new(ErrorCode::MissingVolume, error))
    }
}

/// With another extension, which is written in capital letters if the old one was.
fn with_extension(path: &Path, extension: &str) -> PathBuf {
    let old = path.extension().unwrap_or_default().as_encoded_bytes();
    let has = |is_kind: fn(&u8) -> bool| old.iter().any(is_kind);
    match has(u8::is_ascii_uppercase) && !has(u8::is_ascii_lowercase) {
        true => path.with_extension(extension.to_ascii_uppercase()),
        false => path.with_extension(extension),
    }
}
