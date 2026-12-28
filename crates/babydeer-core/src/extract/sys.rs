//! Working in folders that are held open.
//!
//! A path only says where something was a moment ago. Any part of it may have
//! been replaced by a link since then: by another entry of the archive, by an
//! archive extracted earlier, or by another program. A [`Folder`] is the thing
//! itself. What is in it is addressed by its bare name, and no function here
//! follows a link, with the exception of [`Folder::open`].

use std::{ffi::OsStr, io};

use crate::time::Timestamp;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(super) use unix::{Folder, MAX_PATH_LEN, links_are_unsupported, path_len};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::{Folder, MAX_PATH_LEN, links_are_unsupported, path_len};

/// Tells a file or folder from everything else that exists at the same time.
/// Different names of the same file have the same identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct FileId(u64, u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Folder,
    /// A symbolic link, or a junction on Windows.
    Link,
    /// Devices, pipes and sockets.
    Other,
}

/// What a name stands for at the moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    pub kind: Kind,
    pub id: FileId,
    pub size: u64,
    pub modified: Option<Timestamp>,
    /// See [`Access`].
    pub attributes: u32,
}

/// The attributes of a new file or folder: permission bits on Unix,
/// `FILE_ATTRIBUTE_*` bits on Windows.
///
/// Files are created with enough rights to be written and with no more than they
/// will have in the end, so that nobody can take a look in the meantime.
/// [`finish`](Access::finish) does the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// Those of any other new file.
    Usual,
    /// Those stored in the archive, but on Unix no more than the umask allows
    /// and nothing dangerous.
    Stored(u32),
    /// Those stored in the archive, whatever they are.
    Exact(u32),
    /// Those of the file that is being replaced.
    Inherited(u32),
}

/// Refuse anything that is more than the name of something in a folder. Names
/// have been cleaned before, so this only guards against mistakes.
fn plain(name: &OsStr) -> io::Result<&OsStr> {
    let bytes = name.as_encoded_bytes();
    let special = |b: &u8| matches!(b, b'/' | 0) || cfg!(windows) && matches!(b, b'\\' | b':');
    if matches!(bytes, b"" | b"." | b"..") || bytes.iter().any(special) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a plain file name",
        ));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::{Read, Write},
        path::Path,
    };

    use super::*;

    fn name(name: &str) -> &OsStr {
        OsStr::new(name)
    }

    fn temp() -> (tempfile::TempDir, Folder) {
        let dir = tempfile::tempdir().unwrap();
        let path = fs::canonicalize(dir.path()).unwrap();
        let folder = Folder::open(&path).unwrap();
        (dir, folder)
    }

    fn put(folder: &Folder, at: &str, content: &str) {
        let mut file = folder.make_file(name(at), Access::Usual).unwrap();
        file.write_all(content.as_bytes()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn restrict_only_the_new_draft_without_inherited_denial() {
        use std::os::windows::fs::OpenOptionsExt;

        let (dir, folder) = temp();
        let mut draft = folder.make_file(name("draft"), Access::Usual).unwrap();
        let id = FileId::of(&draft).unwrap();
        let other = folder.make_file(name("other"), Access::Usual).unwrap();
        let executable = |file: &str| {
            fs::File::options()
                .access_mode(0x20)
                .open(dir.path().join(file))
        };
        assert!(executable("draft").is_ok());
        assert!(folder.restrict_draft(name("other"), id).is_err());
        assert!(executable("other").is_ok());
        folder.restrict_draft(name("draft"), id).unwrap();
        draft.write_all(b"data").unwrap();
        assert_eq!(
            executable("draft").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(executable("other").is_ok());
        drop(other);
    }

    /// `None` where links cannot be created: on Windows without a privilege.
    fn link(folder: &Folder, at: &str, target: &str, to_folder: bool) -> Option<()> {
        match folder.make_link(name(at), target, to_folder) {
            Err(e) if links_are_unsupported(&e) => None,
            result => {
                result.unwrap();
                Some(())
            }
        }
    }

    #[test]
    fn only_plain_names_are_accepted() {
        let (_dir, folder) = temp();
        for bad in ["", ".", "..", "a/b", "/a", "a/", "a\0"] {
            assert!(folder.make_folder(name(bad), Access::Usual).is_err());
            assert!(folder.make_file(name(bad), Access::Usual).is_err());
            assert!(folder.enter(name(bad)).is_err());
            assert!(folder.look(name(bad)).is_err());
            assert!(folder.make_link(name(bad), "x", false).is_err());
        }
        assert_eq!(plain(name("a\\b")).is_ok(), cfg!(unix));
        assert_eq!(plain(name("a:b")).is_ok(), cfg!(unix));
    }

    #[test]
    fn a_folder_stays_the_same_whatever_its_name_stands_for() {
        let (dir, top) = temp();
        top.make_folder(name("a"), Access::Usual).unwrap();
        let a = top.enter(name("a")).unwrap().unwrap();
        assert_eq!(top.look(name("a")).unwrap().unwrap().id, a.id());
        // Windows does not let anybody rename a folder that is in use.
        let is_renamed = fs::rename(dir.path().join("a"), dir.path().join("b")).is_ok();
        assert!(is_renamed || cfg!(windows));
        if is_renamed {
            fs::create_dir(dir.path().join("a")).unwrap();
            assert_ne!(top.look(name("a")).unwrap().unwrap().id, a.id());
            assert_eq!(top.look(name("b")).unwrap().unwrap().id, a.id());
            put(&a, "x", "");
            assert!(dir.path().join("b/x").exists());
        }
    }

    #[test]
    fn everything_is_seen_for_what_it_is() {
        let (_dir, folder) = temp();
        put(&folder, "file", "content");
        folder.make_folder(name("folder"), Access::Usual).unwrap();
        let kind = |at| folder.look(name(at)).unwrap().map(|found| found.kind);
        assert_eq!(kind("file"), Some(Kind::File));
        assert_eq!(kind("folder"), Some(Kind::Folder));
        assert_eq!(kind("nothing"), None);
        let file = folder.look(name("file")).unwrap().unwrap();
        assert_eq!(file.size, 7);
        assert!(file.modified.is_some());
        for (at, target, to_folder) in [
            ("to file", "file", false),
            ("to folder", "folder", true),
            ("to nothing", "nothing", false),
            ("to itself", "to itself", false),
        ] {
            let Some(()) = link(&folder, at, target, to_folder) else {
                return;
            };
            assert_eq!(kind(at), Some(Kind::Link));
            assert_eq!(folder.read_link(name(at)).unwrap(), Path::new(target));
        }
    }

    #[test]
    fn only_real_folders_are_entered() {
        let (_dir, top) = temp();
        put(&top, "file", "");
        top.make_folder(name("folder"), Access::Usual).unwrap();
        assert!(top.enter(name("folder")).unwrap().is_some());
        assert!(top.enter(name("file")).unwrap().is_none());
        assert!(top.enter(name("nothing")).unwrap().is_none());
        for (at, target) in [("link", "folder"), ("dangling", "nothing"), ("up", "..")] {
            if link(&top, at, target, true).is_some() {
                assert!(top.enter(name(at)).unwrap().is_none(), "{at}");
                assert!(top.handle(name(at)).is_err(), "{at}");
                assert!(top.open_file(name(at)).is_err(), "{at}");
            }
        }
    }

    #[test]
    fn nothing_new_takes_the_place_of_something_else() {
        let (_dir, folder) = temp();
        put(&folder, "file", "old");
        folder.make_folder(name("folder"), Access::Usual).unwrap();
        link(&folder, "link", "nothing", false);
        put(&folder, "draft", "new");
        for at in ["file", "folder", "link"] {
            if folder.look(name(at)).unwrap().is_none() {
                continue;
            }
            let taken = [
                folder.make_folder(name(at), Access::Usual).unwrap_err(),
                folder.make_file(name(at), Access::Usual).unwrap_err(),
                folder.take(name(at), &folder, name("draft")).unwrap_err(),
                folder
                    .make_hard_link(name(at), &folder, name("draft"))
                    .unwrap_err(),
            ];
            // Windows calls it "access denied" in some of these cases.
            let expected = |e: &io::Error| {
                e.kind() == io::ErrorKind::AlreadyExists
                    || cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied
            };
            assert!(taken.iter().all(expected), "{at}: {taken:?}");
        }
        assert!(folder.look(name("nothing")).unwrap().is_none());
        let mut content = String::new();
        let mut file = folder.open_file(name("file")).unwrap();
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "old");
    }

    #[test]
    fn files_and_folders_can_be_moved_and_replaced() {
        let (dir, top) = temp();
        top.make_folder(name("sub"), Access::Usual).unwrap();
        let sub = top.enter(name("sub")).unwrap().unwrap();
        put(&sub, "draft", "new");
        top.take(name("moved"), &sub, name("draft")).unwrap();
        assert!(sub.look(name("draft")).unwrap().is_none());

        put(&top, "old", "old");
        let moved = top.look(name("moved")).unwrap().unwrap();
        top.replace(name("old"), &top, name("moved")).unwrap();
        assert_eq!(top.look(name("old")).unwrap(), Some(moved));
        assert_eq!(fs::read(dir.path().join("old")).unwrap(), b"new");

        // Not while it is open on Windows.
        put(&sub, "content", "");
        drop(sub);
        top.take(name("other"), &top, name("sub")).unwrap();
        assert!(dir.path().join("other/content").exists());
        top.remove_folder(name("other")).unwrap_err();
        fs::remove_file(dir.path().join("other/content")).unwrap();
        top.remove_folder(name("other")).unwrap();
        top.remove_file(name("old")).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn hard_links_have_the_same_identity() {
        let (_dir, folder) = temp();
        put(&folder, "a", "");
        put(&folder, "other", "");
        folder
            .make_hard_link(name("b"), &folder, name("a"))
            .unwrap();
        let id = |at| folder.look(name(at)).unwrap().unwrap().id;
        assert_eq!(id("a"), id("b"));
        assert_ne!(id("a"), id("other"));
        let file = folder.open_file(name("a")).unwrap();
        assert_eq!(FileId::of(&file).unwrap(), id("a"));
        // Replacing one by the other does nothing, or removes one of the names.
        folder.replace(name("a"), &folder, name("b")).unwrap();
        assert_eq!(FileId::of(&file).unwrap(), id("a"));
    }

    #[test]
    fn read_only_files_can_be_replaced_and_removed() {
        let (dir, folder) = temp();
        for at in ["a", "b", "c"] {
            put(&folder, at, at);
            let path = dir.path().join(at);
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }
        folder.replace(name("a"), &folder, name("b")).unwrap();
        assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"b");
        let meta = fs::metadata(dir.path().join("a")).unwrap();
        assert!(meta.permissions().readonly());
        folder.take(name("d"), &folder, name("c")).unwrap();
        let meta = fs::metadata(dir.path().join("d")).unwrap();
        assert!(meta.permissions().readonly());
        folder.remove_file(name("a")).unwrap();
        folder.remove_file(name("d")).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
