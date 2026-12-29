//! ImgBurn can split a DVD into consecutive pieces of a plain ISO image.
//! The optional MDS describes the disc. The pieces themselves have no header.
//! [Naming](https://forum.imgburn.com/topic/7636-creaing-an-iso-from-i00-and-mds-files/)
//! and [concatenation](https://forum.imgburn.com/topic/11672-after-spanning-disk-how-do-i-put-them-back-together/).

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Error, ErrorCode, Result,
    source::{ConcatSource, FileSource, SharedSource, SourceExt},
};

use super::{HEAD, SECTOR, is_plain, iso, isz, udf};

/// Only .i00 through .i99. ISZ also uses .i01 and up, with its own signature.
pub(super) fn number(path: &Path) -> Option<usize> {
    let [b'i' | b'I', tens @ b'0'..=b'9', ones @ b'0'..=b'9'] =
        path.extension()?.as_encoded_bytes()
    else {
        return None;
    };
    Some(usize::from((tens - b'0') * 10 + (ones - b'0')))
}

fn missing(part: &Path) -> Error {
    Error::new(
        ErrorCode::MissingVolume,
        "a part of the disc image is missing",
    )
    .with_path(part)
}

/// Prefer the spelling on the selected file, including in a missing-volume error.
fn letters(path: &Path) -> [char; 2] {
    if path
        .extension()
        .is_some_and(|e| e.as_encoded_bytes().starts_with(b"I"))
    {
        ['I', 'i']
    } else {
        ['i', 'I']
    }
}

/// Accept both cases of the extension, but never follow a link in place of a part.
fn part(path: &Path, index: usize) -> Result<Option<PathBuf>> {
    for letter in letters(path) {
        let part = path.with_extension(format!("{letter}{index:02}"));
        match fs::symlink_metadata(&part) {
            Ok(meta) if meta.is_file() => return Ok(Some(part)),
            Ok(_) => return Err(missing(&part)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::from(e).with_path(part)),
        }
    }
    Ok(None)
}

/// The user may have opened any part, or reached the image through its MDS.
pub(super) fn open(
    path: &Path,
    selected: Option<&SharedSource>,
    mds_sectors: Option<u64>,
) -> Result<(SharedSource, Vec<PathBuf>)> {
    let wanted = number(path).ok_or_else(|| Error::unsupported_format("not an ISO part"))?;
    let mut files = Vec::new();
    let mut parts = Vec::new();
    let mut size = 0u64;
    let mut part_len = 0;
    let mut sectors = None;
    for index in 0..100 {
        let Some(file) = part(path, index)? else {
            if index == 1 && wanted == 0 && size < HEAD as u64 && part(path, 2)?.is_none() {
                return Err(Error::unsupported_format(
                    "the file is too small to be a disc image",
                ));
            }
            let [letter, _] = letters(path);
            return Err(missing(&path.with_extension(format!("{letter}{index:02}"))));
        };
        let source = match selected.filter(|_| wanted == index) {
            Some(source) => Arc::clone(source),
            None => FileSource::shared(&file)?,
        };
        if isz::is_header(&source.read_up_to_at(0, 16)?) {
            return Err(missing(&file));
        }
        if index == 0 {
            part_len = source.size();
        }
        let len = source.size();
        if len == 0 || len > part_len {
            return Err(Error::corrupt("invalid size of a disc image part").with_path(file));
        }
        size = size
            .checked_add(len)
            .ok_or_else(|| Error::corrupt("disc image too large"))?;
        files.push(file);
        parts.push(source);
        // Only include files needed by the image. A user may later send the
        // archive and all of its volumes to the trash. Do not claim a neighbour
        // just because its name matches.
        if sectors.is_none() && size >= HEAD as u64 {
            // A descriptor can be split between two parts. Only parse the
            // complete sectors we have so far.
            let prefix: SharedSource = Arc::new(ConcatSource::new(parts.clone()));
            let prefix = prefix.slice(0, size - size % SECTOR)?;
            if !is_plain(&prefix.read_up_to_at(0, HEAD)?) {
                return Err(Error::unsupported_format(
                    "the parts do not form a disc image",
                ));
            }
            sectors = iso::Descriptors::read(&prefix, 0, true)?.map(|d| d.end());
            if sectors.is_none() && udf::is_announced(&prefix, 0) {
                // Pure UDF has no ISO length. Without an MDS we need a
                // matching final anchor or a valid virtual allocation table.
                sectors = match mds_sectors {
                    Some(end) => Some(end),
                    None if udf::is_disc_end(&prefix)? => Some(size / SECTOR),
                    None => None,
                };
            }
        }
        if let Some(end) = sectors
            && size / SECTOR >= end
        {
            if wanted >= files.len() {
                return Err(Error::unsupported_format(
                    "the part is beyond the end of the disc",
                ));
            }
            if mds_sectors.is_some_and(|n| n < end || n > size / SECTOR) {
                return Err(Error::corrupt("the MDS and ISO lengths disagree"));
            }
            if !size.is_multiple_of(SECTOR) {
                return Err(Error::truncated(
                    "the last sector of the disc is incomplete",
                ));
            }
            return Ok((Arc::new(ConcatSource::new(parts)), files));
        }
        if len < part_len {
            return Err(Error::truncated("a part of the disc image is short"));
        }
    }
    Err(Error::truncated(
        "the image does not contain the entire volume",
    ))
}
