//! Careful changes to files in the home folder.

use std::{
    fs, io,
    io::Write as _,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

use babydeer_core::{Result, ResultExt as _};

/// The text of a file, or nothing if there is none.
pub fn read(path: &Path) -> Result<Option<String>> {
    if_any(path, fs::read_to_string(path))
}

/// Like [`read`], for a file of the user that is written back with [`write_back`].
/// Lines nobody else looks at can be in any encoding, and have to stay as they are.
pub fn read_any(path: &Path) -> Result<Option<String>> {
    let bytes = if_any(path, fs::read(path))?;
    Ok(bytes.map(|bytes| decode(&bytes)))
}

fn if_any<T>(path: &Path, content: io::Result<T>) -> Result<Option<T>> {
    match content {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).at_path(path),
    }
}

/// Stands for the byte 0 where bytes are not UTF-8. This one and the following 255
/// characters, the last ones of Unicode, have no meaning.
const FIRST_BYTE: u32 = 0x10_ff00;

fn decode(bytes: &[u8]) -> String {
    let keep = |byte: &u8| char::from_u32(FIRST_BYTE + u32::from(*byte)).unwrap_or_default();
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if u32::from(c) < FIRST_BYTE {
                text.push(c);
            } else {
                // One of these characters itself, which must not become a single byte.
                text.extend(c.encode_utf8(&mut [0; 4]).as_bytes().iter().map(keep));
            }
        }
        text.extend(chunk.invalid().iter().map(keep));
    }
    text
}

fn encode(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        match u32::from(c).checked_sub(FIRST_BYTE).map(u8::try_from) {
            Some(Ok(byte)) => bytes.push(byte),
            _ => bytes.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    bytes
}

/// Replaces a file in one step, so that a crash never leaves half of it. Returns
/// whether that was necessary.
///
/// Links are followed: people keep such files in a collection of settings, which can
/// be incomplete.
pub fn write(path: &Path, content: impl AsRef<[u8]>, executable: bool) -> Result<bool> {
    let content = content.as_ref();
    let real = destination(path).at_path(path)?;
    let mode = fs::metadata(&real)
        .map(|m| m.permissions().mode() & 0o777)
        .ok();
    let mode = match (executable, mode) {
        (true, _) => 0o755,
        (false, mode) => mode.unwrap_or(0o644),
    };
    let same_mode = fs::metadata(&real).is_ok_and(|m| m.permissions().mode() & 0o777 == mode);
    if same_mode && fs::read(&real).is_ok_and(|old| old == content) {
        return Ok(false);
    }
    replace(&real, content, mode).at_path(path)?;
    Ok(true)
}

/// The end of a chain of links, whether there is a file or not.
fn destination(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // Linux itself does not follow more.
    for _ in 0..40 {
        let Ok(target) = fs::read_link(&path) else {
            return Ok(path);
        };
        // An absolute target replaces the folder.
        path = path.parent().unwrap_or(&path).join(target);
    }
    Err(rustix::io::Errno::LOOP.into())
}

fn replace(path: &Path, content: &[u8], mode: u32) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let mut file = tempfile::Builder::new()
        .prefix(".babydeer-")
        .tempfile_in(folder)?;
    file.write_all(content)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Replaces a file by a changed text of [`read_any`]. Returns whether that was
/// necessary.
pub fn write_back(path: &Path, text: &str) -> Result<bool> {
    write(path, encode(text), false)
}

/// Returns whether there was a file.
pub fn remove(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).at_path(path),
    }
}

/// What is in a folder, by name.
pub fn entries(folder: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut paths: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
    paths.sort();
    paths
}

/// Whether both are the same program, perhaps through a link.
pub fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn replaces_what_a_link_leads_to() {
        let folder = tempfile::tempdir().unwrap();
        let (real, link) = (folder.path().join("a/real"), folder.path().join("link"));
        assert!(write(&real, "one", false).unwrap());
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, &link).unwrap();
        assert!(!write(&link, "one", false).unwrap(), "nothing to do");
        assert!(write(&link, "two", false).unwrap());
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "two");
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(write(&link, "two", true).unwrap(), "now executable");
        assert_eq!(entries(folder.path()).len(), 2, "no temporary files");
    }

    #[test]
    fn a_link_may_lead_to_a_file_that_is_missing() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        symlink("settings/list", path("link")).unwrap();
        symlink("link", path("first")).unwrap();
        assert!(write(&path("first"), "one", false).unwrap());
        assert_eq!(fs::read_to_string(path("settings/list")).unwrap(), "one");
        assert!(path("first").is_symlink() && path("link").is_symlink());
        symlink("a", path("b")).unwrap();
        symlink("b", path("a")).unwrap();
        assert!(write(&path("a"), "one", false).is_err(), "a circle");
        assert!(path("a").is_symlink() && path("b").is_symlink());
    }

    #[test]
    fn every_byte_can_be_written_back() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("file");
        let mut bytes: Vec<u8> = (0..=255).collect();
        bytes.extend("메일 \u{10ffb0}\u{10ffff}".bytes());
        fs::write(&path, &bytes).unwrap();
        assert!(read(&path).is_err());
        let text = read_any(&path).unwrap().unwrap();
        assert!(text.contains(" !\"#") && text.contains("메일 "));
        assert!(!write_back(&path, &text).unwrap());
        write_back(&path, &format!("{text}\n")).unwrap();
        bytes.push(b'\n');
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}
