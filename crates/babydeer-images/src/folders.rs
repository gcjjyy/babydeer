//! From the records of a file system to a list of files.
//!
//! In file systems whose folders have numbers (HFS, HFS+, APFS) names and files are kept
//! apart: a name belongs to a folder and refers to a file or to another folder. Several
//! names for the same file are hard links.

use std::{
    collections::{HashMap, HashSet},
    mem,
    ops::Range,
};

use babydeer_core::{Ctx, EntryKind, Error, Metadata, Result};

use crate::volume::{Content, Name, Node};

const MAX_DEPTH: usize = 256;

/// The smaller numbers are reserved in all of these file systems: 1 is that in which the
/// root folder would be, and APFS has some for files that have been deleted.
const FIRST_USED: u64 = 16;

/// A file, link or folder without a name.
#[derive(Debug)]
pub(crate) struct Object {
    pub meta: Metadata,
    pub target: Option<Name>,
    pub size: Option<u64>,
    pub packed_size: Option<u64>,
    pub method: Option<&'static str>,
    pub content: Content,
    /// The number of a folder.
    pub folder: Option<u64>,
}

impl Object {
    pub fn new(meta: Metadata) -> Self {
        Object {
            meta,
            target: None,
            size: None,
            packed_size: None,
            method: None,
            content: Content::Nothing,
            folder: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Link {
    /// The number of the folder it is in.
    pub parent: u64,
    pub name: Name,
    /// Which object it refers to.
    pub object: usize,
}

/// A folder whose content is being listed.
struct Level {
    folder: u64,
    /// The node of the folder.
    node: Option<usize>,
    links: Range<usize>,
}

struct Walk<'a> {
    links: Vec<Link>,
    objects: Vec<Object>,
    ctx: &'a Ctx,
    lenient: bool,
    /// Where the links of a folder are in `links`.
    folders: HashMap<u64, Range<usize>>,
    listed: HashSet<u64>,
    most: usize,
    damaged: bool,
    nodes: Vec<Node>,
}

/// List everything below the folder with the number `root`, folders before their content
/// and names in the given order. The second value tells whether something was left out.
///
/// Folders that contain themselves and names in folders that do not exist are an error. If
/// `lenient`, the former are left out and the latter are listed below `lost+found`.
pub(crate) fn list(
    mut links: Vec<Link>,
    objects: Vec<Object>,
    root: u64,
    lenient: bool,
    ctx: &Ctx,
) -> Result<(Vec<Node>, bool)> {
    links.sort_by_key(|link| link.parent);
    let mut folders = HashMap::new();
    let mut start = 0;
    for links in links.chunk_by(|a, b| a.parent == b.parent) {
        folders.insert(links[0].parent, start..start + links.len());
        start += links.len();
    }
    let mut walk = Walk {
        // Folders can have several names, too, so there may be more files than links. Each
        // folder that holds the next one twice doubles their number, though.
        most: links.len().saturating_mul(16).saturating_add(1024),
        links,
        objects,
        ctx,
        lenient,
        folders,
        listed: HashSet::new(),
        damaged: false,
        nodes: Vec::new(),
    };
    walk.folder(root, None)?;
    walk.lost_folders()?;
    Ok((walk.nodes, walk.damaged))
}

impl Walk<'_> {
    /// List what is in a folder and in the folders below it.
    fn folder(&mut self, folder: u64, node: Option<usize>) -> Result<()> {
        let mut open = HashSet::from([folder]);
        let mut levels = vec![self.level(folder, node)];
        while let Some(level) = levels.last_mut() {
            let Some(at) = level.links.next() else {
                open.remove(&level.folder);
                levels.pop();
                continue;
            };
            let parent = level.node;
            let folder = self.add(at, parent)?;
            let Some(folder) = folder else { continue };
            if !open.insert(folder) || levels.len() == MAX_DEPTH {
                if !self.lenient {
                    return Err(Error::corrupt("the folders of the image form a loop"));
                }
                open.remove(&folder);
                self.damaged = true;
                self.nodes.pop();
                // The folder that is entered already is still open.
                open.extend(levels.iter().map(|level| level.folder));
                continue;
            }
            let node = self.nodes.len() - 1;
            levels.push(self.level(folder, Some(node)));
        }
        Ok(())
    }

    fn level(&mut self, folder: u64, node: Option<usize>) -> Level {
        self.listed.insert(folder);
        Level {
            folder,
            node,
            links: self.folders.get(&folder).cloned().unwrap_or(0..0),
        }
    }

    /// Returns the number of the folder, if it is one.
    fn add(&mut self, at: usize, parent: Option<usize>) -> Result<Option<u64>> {
        let link = &mut self.links[at];
        let object = self.objects.get_mut(link.object);
        let object = object.ok_or_else(|| Error::internal("a name refers to nothing"))?;
        let mut node = Node::new(parent, link.name.clone(), EntryKind::File);
        node.meta = object.meta.clone();
        node.target = object.target.clone();
        if node.meta.kind.is_file() && node.target.is_none() {
            // Only the first of several names gets the content.
            node.identity = Some(link.object as u64);
            node.size = object.size;
            node.packed_size = object.packed_size;
            node.method = object.method;
            node.content = mem::replace(&mut object.content, Content::Nothing);
        }
        let folder = object.folder;
        if self.nodes.len() >= self.most {
            return Err(Error::corrupt(
                "the folders of the image are linked in circles",
            ));
        }
        self.nodes.push(node);
        self.ctx.limits().check_entries(self.nodes.len() as u64)?;
        if self.nodes.len().is_multiple_of(1024) {
            self.ctx.check_cancelled()?;
        }
        Ok(folder)
    }

    fn lost_folders(&mut self) -> Result<()> {
        // Only the topmost folders: those below them are listed on the way.
        let existing: HashSet<u64> = self.objects.iter().filter_map(|o| o.folder).collect();
        let mut lost: Vec<u64> = self.folders.keys().copied().collect();
        lost.retain(|folder| {
            *folder >= FIRST_USED && !existing.contains(folder) && !self.listed.contains(folder)
        });
        if lost.is_empty() {
            return Ok(());
        }
        if !self.lenient {
            return Err(Error::corrupt("a folder of the image is missing"));
        }
        lost.sort_unstable();
        self.damaged = true;
        let folder =
            |parent, name: String| Node::new(parent, Name::Text(name), EntryKind::Directory);
        let top = self.nodes.len();
        self.nodes.push(folder(None, "lost+found".to_owned()));
        for number in lost {
            self.nodes.push(folder(Some(top), number.to_string()));
            self.folder(number, Some(self.nodes.len() - 1))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    fn link(parent: u64, name: &str, object: usize) -> Link {
        let name = Name::Text(name.into());
        Link {
            parent,
            name,
            object,
        }
    }

    fn folder(number: u64) -> Object {
        let kind = EntryKind::Directory;
        let meta = Metadata {
            kind,
            ..Metadata::default()
        };
        Object {
            folder: Some(number),
            ..Object::new(meta)
        }
    }

    fn file() -> Object {
        Object::new(Metadata::default())
    }

    /// The names with the numbers of the folders they are in.
    fn listing(links: Vec<Link>, objects: Vec<Object>, lenient: bool) -> Result<Vec<String>> {
        let (nodes, _) = list(links, objects, 2, lenient, &Ctx::default())?;
        let nodes = nodes.iter().map(|node| {
            let Name::Text(name) = &node.name else {
                panic!()
            };
            let parent = node
                .parent
                .map_or("-".to_owned(), |parent| parent.to_string());
            format!("{parent}/{name}")
        });
        Ok(nodes.collect())
    }

    #[test]
    fn folders_come_before_their_content() {
        let objects = vec![folder(20), folder(30), file(), file()];
        let links = vec![
            link(20, "b", 3),
            link(2, "a", 0),
            link(2, "z", 2),
            link(20, "sub", 1),
            link(30, "x", 2),
        ];
        let expected = ["-/a", "0/b", "0/sub", "2/x", "-/z"];
        assert_eq!(listing(links, objects, false).unwrap(), expected);
    }

    #[test]
    fn loops_are_noticed() {
        let objects = || vec![folder(20), folder(2)];
        let links = || {
            vec![
                link(2, "a", 0),
                link(20, "b", 0),
                link(20, "c", 1),
                link(20, "d", 0),
            ]
        };
        let error = listing(links(), objects(), false).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Corrupt);
        assert_eq!(listing(links(), objects(), true).unwrap(), ["-/a"]);

        let objects = || (3..1000).map(folder).collect();
        let links = || (2..999).map(|i| link(i, "n", i as usize - 2)).collect();
        let error = listing(links(), objects(), false).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Corrupt);
        assert_eq!(
            listing(links(), objects(), true).unwrap().len(),
            MAX_DEPTH - 1
        );
    }

    /// Every folder holds the next one twice, which doubles the number of files.
    #[test]
    fn repeated_folders_do_not_fill_the_memory() {
        let objects = (3..100).map(folder).collect();
        let links =
            (2..99).flat_map(|i| [link(i, "a", i as usize - 2), link(i, "b", i as usize - 2)]);
        let error = listing(links.collect(), objects, true).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Corrupt);
    }

    #[test]
    fn files_of_lost_folders_are_found() {
        let objects = || vec![folder(20), file(), file()];
        let links = || vec![link(20, "x", 1), link(77, "sub", 0), link(77, "y", 2)];
        let expected = ["-/lost+found", "0/77", "1/sub", "2/x", "1/y"];
        assert_eq!(listing(links(), objects(), true).unwrap(), expected);
        let error = listing(links(), objects(), false).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Corrupt);

        let objects = vec![folder(2), folder(3), file()];
        let links = vec![
            link(1, "root", 0),
            link(1, "private-dir", 1),
            link(3, "x", 2),
        ];
        assert!(listing(links, objects, true).unwrap().is_empty());
    }
}
