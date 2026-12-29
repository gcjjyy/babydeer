//! Names for new files.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::{Engine, format::FormatInfo, output::Output};

use crate::settings::{CreateSettings, DateSuffix};

/// Only a file name can be suggested. In particular, never interpret a path,
/// an alternate data stream or a strftime directive that inserts a newline.
pub(crate) fn valid_template(pattern: &str) -> bool {
    let Some((before, after)) = pattern.split_once("{name}") else {
        return false;
    };
    if pattern.chars().count() > 128 || pattern.trim() != pattern {
        return false;
    }
    for part in [before, after] {
        let mut chars = part.chars();
        while let Some(c) = chars.next() {
            if c.is_control() || "<>:\"/\\|?*{}".contains(c) {
                return false;
            }
            if c == '%' && !chars.next().is_some_and(|c| "YymdHMS%".contains(c)) {
                return false;
            }
        }
    }
    true
}

/// Resolve the local time once for all the files in a job. Source names may
/// contain '%' themselves and never participate in formatting.
pub(crate) fn name_pattern(settings: &CreateSettings) -> String {
    let pattern = match settings.date_suffix {
        DateSuffix::None => return "{name}".into(),
        DateSuffix::Date => "{name}_%Y-%m-%d",
        DateSuffix::DateTime => "{name}_%Y-%m-%d_%H-%M-%S",
        DateSuffix::Custom if valid_template(&settings.name_template) => &settings.name_template,
        DateSuffix::Custom => return "{name}".into(),
    };
    jiff::ZonedDateTime::now().strftime(pattern).to_string()
}

/// Whether something would be in the way of a new archive, which may consist of
/// several files with names of their own.
pub(crate) fn is_taken(engine: &Engine, path: &Path, format: &FormatInfo, split: bool) -> bool {
    let exists = |p: &Path| fs::symlink_metadata(p).is_ok();
    if !split {
        return exists(path);
    }
    let first = engine
        .format_by_id(format.id)
        .map(|(handler, _)| Output::naming_of(handler)(path, 0, 2));
    exists(path) || first.is_some_and(|p| exists(&p))
}

/// The path itself if it is free, otherwise `name (2).ext`, `name (3).ext`...
pub(crate) fn free_path(engine: &Engine, path: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    if !taken(path) {
        return path.to_path_buf();
    }
    let name = file_name(path);
    let (stem, extension) = engine.split_extension(&name);
    (2..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){extension}")))
        .find(|p| !taken(p))
        .unwrap_or_else(|| path.to_path_buf())
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The folder a file is in; never empty.
pub(crate) fn parent(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// How an archive is called, without folder and extension.
fn base_name(engine: &Engine, first: &Path, multiple: bool, format: &FormatInfo) -> String {
    let holds_one = format.write.is_some_and(|w| !w.multiple_entries);
    if !multiple && (holds_one || first.file_name().is_none()) {
        // `data.csv.gz` has to give back `data.csv`.
        return file_name(first);
    }
    engine.suggested_stem(first, multiple, !multiple && first.is_dir())
}

/// Where to put an archive made from these files if nobody says otherwise: next
/// to them, named after the only one or after their folder.
pub(crate) fn suggested_output(
    engine: &Engine,
    inputs: &[PathBuf],
    format: &FormatInfo,
) -> PathBuf {
    // "." and ".." have no name of their own.
    let absolute = |p: &Path| {
        let p = if p.file_name().is_none() || p.ends_with(".") {
            fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
        } else {
            p.to_path_buf()
        };
        std::path::absolute(&p).unwrap_or(p)
    };
    let first = inputs.first().map(|p| absolute(p)).unwrap_or_default();
    let folder = parent(&first);
    let mut name = base_name(engine, &first, inputs.len() != 1, format);
    if name.is_empty() {
        name = "archive".to_owned();
    }
    folder.join(format!("{name}.{}", extension(format)))
}

/// Preserve the entire archive extension, including compound ones.
pub(crate) fn named(path: &Path, format: &FormatInfo, pattern: &str) -> PathBuf {
    let ext = format!(".{}", extension(format));
    match file_name(path).strip_suffix(&ext) {
        Some(stem) if pattern != "{name}" => {
            path.with_file_name(pattern.replacen("{name}", stem, 1) + &ext)
        }
        _ => path.to_owned(),
    }
}

pub(crate) fn extension(format: &FormatInfo) -> &'static str {
    format.extensions.first().copied().unwrap_or(format.id)
}

/// One output for each input, none twice.
///
/// `cover.psd` and `cover.tif` would both become `cover.zip`; then they keep
/// their extensions.
pub(crate) fn outputs_for_each(
    engine: &Engine,
    inputs: &[PathBuf],
    format: &FormatInfo,
    folder: Option<&Path>,
) -> Vec<PathBuf> {
    let place = |input: &Path, name: &str| {
        let folder = folder.map_or_else(|| parent(input), Path::to_path_buf);
        folder.join(format!("{name}.{}", extension(format)))
    };
    let key = |path: &Path| path.to_string_lossy().to_lowercase();
    let short: Vec<PathBuf> = inputs
        .iter()
        .map(|input| place(input, &base_name(engine, input, false, format)))
        .collect();
    let mut uses: HashMap<String, usize> = HashMap::new();
    for path in &short {
        *uses.entry(key(path)).or_default() += 1;
    }
    let mut used = HashSet::new();
    inputs
        .iter()
        .zip(short)
        .map(|(input, short)| {
            let path = if uses.get(&key(&short)) == Some(&1) {
                short
            } else {
                place(input, &file_name(input))
            };
            let path = free_path(engine, &path, |p| used.contains(&key(p)));
            used.insert(key(&path));
            path
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::TestBox;

    use super::*;

    fn format(engine: &Engine) -> &'static FormatInfo {
        engine.formats().next().unwrap()
    }

    #[test]
    fn numbers_go_in_front_of_the_extension() {
        let engine = TestBox::engine();
        let taken = ["a.tbox", "a (2).tbox", "b.txt", "folder.d", ".rc"].map(PathBuf::from);
        for (path, expected) in [
            ("a.tbox", "a (3).tbox"),
            ("b.txt", "b (2).txt"),
            (".rc", ".rc (2)"),
            ("new.tbox", "new.tbox"),
        ] {
            let free = free_path(&engine, Path::new(path), |p| taken.contains(&p.into()));
            assert_eq!(free, Path::new(expected));
        }
    }

    #[test]
    fn archives_are_named_after_their_content() {
        let engine = TestBox::engine();
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap().join("trip");
        fs::create_dir_all(root.join("v1.2")).unwrap();
        fs::write(root.join("report.final.docx"), "").unwrap();
        let suggest = |names: &[&str]| {
            let inputs: Vec<_> = names.iter().map(|n| root.join(n)).collect();
            suggested_output(&engine, &inputs, format(&engine))
        };
        assert_eq!(suggest(&["v1.2"]), root.join("v1.2.tbox"));
        assert_eq!(
            suggest(&["report.final.docx"]),
            root.join("report.final.tbox")
        );
        assert_eq!(
            suggest(&["v1.2", "report.final.docx"]),
            root.join("trip.tbox")
        );
        assert_eq!(suggest(&["v1.2/.."]), root.with_file_name("trip.tbox"));
    }

    #[test]
    fn selection_names_match_the_suggested_archive_without_opening_the_input() {
        let engine = babydeer_formats::engine();
        let root = Path::new("여름.2026");
        let photo = root.join("사진.final.jpg");
        assert_eq!(engine.suggested_stem(&photo, false, false), "사진.final");
        assert_eq!(engine.suggested_stem(&photo, true, false), "여름.2026");
        assert_eq!(engine.suggested_stem(root, false, true), "여름.2026");
        assert_eq!(
            engine.suggested_stem(Path::new("photos.tar.gz"), false, false),
            "photos"
        );
        assert_eq!(engine.suggested_stem(Path::new(".rc"), false, false), ".rc");
        assert_eq!(
            engine.suggested_stem(Path::new("/a"), true, false),
            "archive"
        );
        let gzip = engine.format_by_id("gz").unwrap().1;
        assert!(suggested_output(&engine, &[photo], gzip).ends_with("사진.final.jpg.gz"));
    }

    #[test]
    fn files_that_differ_only_in_their_extension_do_not_collide() {
        let engine = TestBox::engine();
        let inputs =
            ["d/cover.psd", "d/cover.tif", "d/other.txt", "e/other.txt"].map(PathBuf::from);
        let outputs = outputs_for_each(&engine, &inputs, format(&engine), None);
        let expected = [
            "d/cover.psd.tbox",
            "d/cover.tif.tbox",
            "d/other.tbox",
            "e/other.tbox",
        ];
        assert_eq!(outputs, expected.map(PathBuf::from));
        let outputs = outputs_for_each(&engine, &inputs, format(&engine), Some(Path::new("o")));
        let expected = [
            "o/cover.psd.tbox",
            "o/cover.tif.tbox",
            "o/other.txt.tbox",
            "o/other.txt (2).tbox",
        ];
        assert_eq!(outputs, expected.map(PathBuf::from));
    }
}
