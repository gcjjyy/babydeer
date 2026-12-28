//! Names for the entries of a new archive: text that no other entry has.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Component, Path},
};

use unicode_normalization::UnicodeNormalization;

use crate::{
    charset::CodePage,
    error::{Error, Result},
    sanitize::folded,
};

/// The names given to items so far.
pub struct Names<'a> {
    /// Whether something that the items will join has a name.
    is_taken: &'a dyn Fn(&str) -> bool,
    /// Index of the item.
    pub items: HashMap<String, usize>,
    /// Inputs from different folders are likely to be unpacked into a single one,
    /// where upper and lower case may not make a difference.
    roots: HashSet<String>,
    /// How many items wanted to have the same name.
    wanted: HashMap<String, usize>,
}

impl<'a> Names<'a> {
    pub fn new(is_taken: &'a dyn Fn(&str) -> bool) -> Self {
        Names {
            is_taken,
            items: HashMap::new(),
            roots: HashSet::new(),
            wanted: HashMap::new(),
        }
    }

    pub fn claim(&mut self, name: &str, index: usize, is_root: bool, is_dir: bool) -> String {
        let mut unique = name.to_owned();
        while self.items.contains_key(&unique)
            || (is_root && self.roots.contains(&folded(&unique)))
            || (unique != name && (self.is_taken)(&unique))
        {
            let count = self.wanted.entry(name.to_owned()).or_insert(1);
            *count += 1;
            unique = match name.rsplit_once('.') {
                Some((stem, extension))
                    if !is_dir && !extension.contains('/') && !last_component(stem).is_empty() =>
                {
                    format!("{stem} ({count}).{extension}")
                }
                _ => format!("{name} ({count})"),
            };
        }
        if is_root {
            self.roots.insert(folded(&unique));
        }
        self.items.insert(unique.clone(), index);
        unique
    }
}

/// Turns names of files into text.
pub struct Text {
    pub compose: bool,
    /// How to read names that are not Unicode, once that is known.
    pub code_page: Option<CodePage>,
    /// All such names.
    pub unknown: Vec<Vec<u8>>,
}

impl Text {
    /// Convert a relative path to an entry name.
    pub fn entry_path(&mut self, path: &Path) -> Result<String> {
        let mut out = String::new();
        for component in path.components() {
            match component {
                Component::Normal(part) => out = join(&out, &self.convert(part)),
                Component::CurDir => {}
                _ => {
                    return Err(Error::invalid_argument("the path is not relative").with_path(path));
                }
            }
        }
        Ok(out)
    }

    pub fn convert(&mut self, name: &OsStr) -> String {
        let text = match name.to_str() {
            Some(text) if text.is_ascii() => return text.to_owned(),
            Some(text) => text.to_owned(),
            None => self.decode(name.as_encoded_bytes()),
        };
        if self.compose {
            text.nfc().collect()
        } else {
            text
        }
    }

    fn decode(&mut self, name: &[u8]) -> String {
        // On Windows this can only be half a character, not another encoding.
        if cfg!(unix) {
            self.unknown.push(name.to_vec());
            if let Some(text) = self.code_page.and_then(|page| page.decode_strict(name)) {
                return text;
            }
        }
        // Replacement characters would make different names equal.
        let mut out = String::new();
        for chunk in name.utf8_chunks() {
            out.push_str(chunk.valid());
            out.extend(chunk.invalid().iter().map(|b| format!("%{b:02X}")));
        }
        out
    }
}

pub fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_owned(),
        (_, true) => a.to_owned(),
        _ => format!("{a}/{b}"),
    }
}

pub fn last_component(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}
