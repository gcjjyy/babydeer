//! File types: which name belongs to which extension.
//! <https://specifications.freedesktop.org/shared-mime-info-spec/latest/>
//!
//! Desktops share a database of types. Most archives are in it, EGG is not, and
//! older systems lack some more, so Baby Deer brings a small package of its own.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
};

use super::places::Places;
use crate::{
    Texts,
    table::{FileType, Kind, TYPES},
    xml::escape,
};

/// A type for the package. Extensions and descriptions come from the table.
struct Definition {
    mime: &'static str,
    /// Bytes at the beginning of every file of this type.
    magic: Option<&'static str>,
    /// Used where no program is known for the type itself.
    parent: Option<&'static str>,
    /// Out of 100; the usual 50 if two patterns fit a name equally well.
    weight: u8,
}

const fn simple(mime: &'static str) -> Definition {
    Definition {
        mime,
        magic: None,
        parent: None,
        weight: 50,
    }
}

const DEFINITIONS: &[Definition] = &[
    // Not in shared-mime-info 2.5.1.
    Definition {
        magic: Some("EGGA"),
        ..simple("application/x-egg")
    },
    Definition {
        // `a.7z.001` has a type of its own.
        weight: 40,
        ..simple("application/x-split-archive")
    },
    Definition {
        magic: Some("IsZ!"),
        ..simple("application/x-isz")
    },
    simple("application/x-daa"),
    Definition {
        magic: Some("Shin, Joon-il. SPACE INTERNATIONAL/SOUTH KOREA"),
        ..simple("application/x-cdspace-lcd")
    },
    simple("application/x-split-disc-image"),
    Definition {
        magic: Some("[CloneCD]"),
        ..simple("application/x-clonecd-control")
    },
    Definition {
        magic: Some("MEDIA DESCRIPTOR"),
        ..simple("application/x-media-descriptor")
    },
    simple("application/x-pmarc"),
    simple("application/x-udf-image"),
    simple("application/x-bh"),
    // Its two-byte signature is too short to distinguish HA from ordinary text.
    simple("application/x-ha"),
    simple("application/x-pea"),
    simple("application/x-xxencode"),
    simple("application/x-mime-encoded"),
    // Since 2.5 of 2026. Ubuntu 24.04 has 2.4.
    simple("application/x-brotli"),
    Definition {
        parent: Some("application/x-brotli"),
        ..simple("application/x-brotli-compressed-tar")
    },
    simple("application/x-nrg"),
    // Since 2.2 of 2022.
    simple("application/x-asar"),
    // Since 2.3 of 2023.
    simple("application/x-zpaq"),
];

/// Types that are too new, or too rare, for the database and the themes of desktops.
pub fn new_types() -> impl Iterator<Item = &'static str> {
    DEFINITIONS.iter().map(|definition| definition.mime)
}

/// The name under which desktops look for the picture of a type.
pub fn picture(mime: &str) -> String {
    mime.replace('/', "-")
}

/// Extensions missing from types that are known otherwise.
const MORE_EXTENSIONS: &[(&str, &str)] = &[
    // shared-mime-info 2.1 on Enterprise Linux 9 lacks both globs.
    ("application/zip", "zipx"),
    ("application/mac-binhex40", "hqx"),
    ("application/x-ms-wim", "esd"),
    ("application/mac-binhex40", "bhx"),
    ("text/x-uuencode", "uu"),
];

/// The first language is for everybody who has no other. `with_pictures` promises that
/// there is one for each of the [`new_types`].
pub fn package(comment: &str, texts: &[(&str, &Texts)], with_pictures: bool) -> String {
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- {comment} -->\n\
         <mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n",
    );
    for definition in DEFINITIONS {
        let mut types = TYPES
            .iter()
            .filter(|t| t.mime().next() == Some(definition.mime));
        let Some(file_type) = types.next() else {
            continue;
        };
        define(&mut xml, definition, file_type, texts, with_pictures);
    }
    for (mime, extension) in MORE_EXTENSIONS {
        let _ = write!(
            xml,
            "  <mime-type type=\"{mime}\">\n    <glob pattern=\"*.{extension}\"/>\n  </mime-type>\n"
        );
    }
    xml.push_str("</mime-info>\n");
    xml
}

fn define(
    xml: &mut String,
    definition: &Definition,
    t: &FileType,
    texts: &[(&str, &Texts)],
    with_pictures: bool,
) {
    let _ = writeln!(xml, "  <mime-type type=\"{}\">", definition.mime);
    for (i, (language, texts)) in texts.iter().enumerate() {
        let text = escape(&texts.description(t));
        let _ = match i {
            0 => writeln!(xml, "    <comment>{text}</comment>"),
            _ => {
                let language = language.replace('-', "_");
                writeln!(xml, "    <comment xml:lang=\"{language}\">{text}</comment>")
            }
        };
    }
    if let Some(parent) = definition.parent {
        let _ = writeln!(xml, "    <sub-class-of type=\"{parent}\"/>");
    }
    let icon = match t.kind {
        // GTK would rather take a general picture from the theme than the right one
        // from another folder. So there must not be a general one.
        _ if with_pictures => &picture(definition.mime),
        Kind::Disc => "media-optical",
        _ => "package-x-generic",
    };
    let _ = writeln!(xml, "    <generic-icon name=\"{icon}\"/>");
    if let Some(magic) = definition.magic {
        let _ = write!(
            xml,
            "    <magic priority=\"50\">\n      \
             <match type=\"string\" value=\"{magic}\" offset=\"0\"/>\n    </magic>\n"
        );
    }
    for extension in t.extensions() {
        let weight = match definition.weight {
            50 => String::new(),
            weight => format!(" weight=\"{weight}\""),
        };
        let _ = writeln!(xml, "    <glob pattern=\"*.{extension}\"{weight}/>");
    }
    xml.push_str("  </mime-type>\n");
}

/// The database of this computer, as far as it is about extensions.
#[derive(Debug, Default)]
pub struct Database {
    /// Extension → weight and type.
    extensions: BTreeMap<String, (u32, String)>,
    /// Type → more general type.
    parents: BTreeMap<String, String>,
}

impl Database {
    /// `own` includes what is installed for this user alone.
    pub fn read(places: &Places, own: bool) -> Self {
        let mut database = Database::default();
        let own = own.then_some(&places.data);
        for folder in own.into_iter().chain(&places.data_dirs) {
            let read = |name: &str| fs::read_to_string(folder.join("mime").join(name));
            for line in read("globs2").unwrap_or_default().lines() {
                database.add_pattern(line);
            }
            for line in read("subclasses").unwrap_or_default().lines() {
                if let Some((child, parent)) = line.split_once(' ') {
                    let parents = &mut database.parents;
                    let entry = parents.entry(child.to_owned());
                    entry.or_insert_with(|| parent.to_owned());
                }
            }
        }
        database
    }

    /// `50:application/zip:*.zip`, sometimes with options at the end.
    fn add_pattern(&mut self, line: &str) {
        let mut fields = line.split(':');
        let (Some(weight), Some(mime), Some(pattern)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return;
        };
        let (Ok(weight), Some(extension)) = (weight.parse(), pattern.strip_prefix("*.")) else {
            return;
        };
        let new = (weight, mime.to_owned());
        let known = self.extensions.entry(extension.to_lowercase());
        let known = known.or_insert_with(|| new.clone());
        if known.0 < weight {
            *known = new;
        }
    }

    pub fn type_of(&self, extension: &str) -> Option<&str> {
        self.extensions
            .get(extension)
            .map(|(_, mime)| mime.as_str())
    }

    /// The type and the more general ones, whose programs open it as well.
    pub fn with_parents<'a>(&'a self, mime: &'a str) -> Vec<&'a str> {
        let mut types = vec![mime];
        while let Some(parent) = types.last().and_then(|last| self.parents.get(*last)) {
            if types.contains(&parent.as_str()) {
                break;
            }
            types.push(parent);
        }
        types
    }

    /// Whether nothing would be missing without our package.
    pub fn is_complete(&self) -> bool {
        let extended = MORE_EXTENSIONS.iter().map(|(mime, _)| *mime);
        let names: BTreeSet<&str> = new_types().chain(extended).collect();
        let ours = TYPES
            .iter()
            .filter(|t| t.mime().next().is_some_and(|m| names.contains(m)));
        ours.flat_map(FileType::extensions)
            .all(|e| self.type_of(e).is_some())
    }

    /// All names under which programs may be registered for a type: those of the
    /// table, and what this system calls the extensions.
    pub fn names(&self, t: &FileType) -> BTreeSet<String> {
        let known = t
            .extensions()
            .filter_map(|e| Some(self.type_of(e)?.to_owned()));
        known.chain(t.mime().map(str::to_owned)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_only_defines_types_of_the_table() {
        for definition in DEFINITIONS {
            let known = TYPES
                .iter()
                .any(|t| t.mime().next() == Some(definition.mime));
            assert!(known, "{}", definition.mime);
        }
        for (mime, extension) in MORE_EXTENSIONS {
            let known = TYPES
                .iter()
                .any(|t| t.mime().any(|m| m == *mime) && t.extensions().any(|e| e == *extension));
            assert!(known, "{mime} {extension}");
        }
    }

    #[test]
    fn the_heaviest_pattern_wins() {
        let mut database = Database::default();
        for line in [
            "# comment",
            "50:application/x-rom:*.iso",
            "80:application/vnd.efi.iso:*.iso",
            "50:application/x-compressed-tar:*.tar.gz",
            "50:application/x-compress:*.Z:cs",
            "10:text/x-readme:readme*",
            "nonsense",
        ] {
            database.add_pattern(line);
        }
        assert_eq!(database.type_of("iso"), Some("application/vnd.efi.iso"));
        assert_eq!(
            database.type_of("tar.gz"),
            Some("application/x-compressed-tar")
        );
        assert_eq!(database.type_of("z"), Some("application/x-compress"));
        assert_eq!(database.type_of("egg"), None);
        assert!(!database.is_complete());
        let parents = &mut database.parents;
        parents.insert("a".into(), "b".into());
        parents.insert("b".into(), "a".into());
        assert_eq!(
            database.with_parents("a"),
            ["a", "b"],
            "ends although it is a circle"
        );
    }
}
