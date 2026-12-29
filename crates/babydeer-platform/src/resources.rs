//! Files for installers, generated from the table of file types.
//!
//! macOS reads file types from the program's bundle, packages for Linux bring a
//! desktop entry and a list of types, and somebody has to draw the pictures. The files
//! are in the repository, so that the app can be built without another tool. This test
//! compares them with the table, and with `BABYDEER_UPDATE_RESOURCES=1` it writes them
//! again.

use std::{collections::BTreeMap, env, fmt::Write as _, fs, path::Path};

use crate::{
    Texts,
    linux::{entry::Entry, mime},
    table::{FileType, Kind, System, TYPES, Uti},
    xml::escape,
};

const COMMENT: &str = "Generated, see README.md in the folder above.";

#[test]
fn explorer_labels_identify_the_program_and_the_output_file() {
    for (language, texts) in translations() {
        assert!(
            texts.get("compress-with").contains(texts.program()),
            "{language}"
        );
        assert_eq!(
            texts.get("compress-to").matches("{name}").count(),
            1,
            "{language}"
        );
    }
}

#[test]
fn files_for_installers_are_up_to_date() {
    let translations = translations();
    let texts: Vec<(&str, &Texts)> = translations.iter().map(|(l, t)| (l.as_str(), t)).collect();
    let mut files = BTreeMap::from([
        ("linux/babydeer.desktop".to_owned(), desktop_entry(&texts)),
        (
            "linux/babydeer.xml".to_owned(),
            mime::package(COMMENT, &texts, true),
        ),
        ("macos/Info.plist".to_owned(), info_plist(&Texts::default())),
        ("types.json".to_owned(), pictures()),
    ]);
    for (language, texts) in &texts {
        // Apple names the two ways to write Chinese after the script.
        let language = match *language {
            "zh-CN" => "zh-Hans",
            "zh-TW" => "zh-Hant",
            other => other,
        };
        let name = format!("macos/{language}.lproj/InfoPlist.strings");
        files.insert(name, info_strings(texts));
    }
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
    let update = env::var_os("BABYDEER_UPDATE_RESOURCES").is_some();
    for (name, content) in &files {
        let path = folder.join(name);
        if update {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
        }
        // On a disagreement, the whole files would hide this message.
        let same = fs::read_to_string(&path).is_ok_and(|current| current == *content);
        assert!(
            same,
            "resources/{name} does not fit to the table any more. Renew it with\n\
             BABYDEER_UPDATE_RESOURCES=1 cargo test -p babydeer-platform installers"
        );
    }
}

/// All languages of the program, English first.
fn translations() -> Vec<(String, Texts)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales");
    let mut found = Vec::new();
    for language in fs::read_dir(folder).unwrap() {
        let language = language.unwrap();
        let Ok(json) = fs::read(language.path().join("system.json")) else {
            continue;
        };
        let name = language.file_name().into_string().unwrap();
        let texts: BTreeMap<String, String> = serde_json::from_slice(&json).unwrap();
        for key in Texts::keys() {
            assert!(texts.contains_key(key), "{key:?} is missing in {name}");
        }
        assert_eq!(
            texts.len(),
            Texts::keys().count(),
            "unknown texts in {name}"
        );
        found.push((name, Texts::from_lookup(|key| texts.get(key).cloned())));
    }
    found.sort_by_key(|(name, _)| (name != "en", name.clone()));
    assert_eq!(
        found[0].1,
        Texts::default(),
        "English is part of the program, too"
    );
    found
}

/// For packages that install the program for everybody. They bring the types, so
/// the program is offered for all of them. Which it is the default for is a matter
/// of each user.
fn desktop_entry(texts: &[(&str, &Texts)]) -> String {
    let mut mime = Vec::new();
    for name in TYPES
        .iter()
        .filter(|t| t.is_offered(System::Linux))
        .flat_map(FileType::mime)
    {
        if !mime.contains(&name) {
            mime.push(name);
        }
    }
    let entry = Entry {
        id: "babydeer",
        program: "babydeer-gui",
        icon: "babydeer-gui",
        mime: &mime,
        texts,
    };
    format!("# {COMMENT}\n{}", entry.render())
}

/// Which pictures `apps/desktop/icons/make.mjs` has to draw. Those with a MIME type
/// are for Linux, too: the themes of desktops have none for them.
fn pictures() -> String {
    let picture = |t: &FileType| {
        let mime = t.mime().next();
        let mime = mime.filter(|mime| mime::new_types().any(|new| new == *mime));
        let mime = mime.map_or_else(String::new, |mime| format!(", \"mime\": \"{mime}\""));
        Some(format!("  {{ \"icon\": \"{}\"{mime} }}", t.icon()?))
    };
    let pictures: Vec<String> = TYPES.iter().filter_map(picture).collect();
    format!("[\n{}\n]\n", pictures.join(",\n"))
}

/// The types macOS learns from the program. It is merged with what Tauri writes.
/// <https://developer.apple.com/documentation/uniformtypeidentifiers/defining-file-and-data-types-for-your-app>
fn info_plist(texts: &Texts) -> String {
    let mut documents = String::new();
    let mut declarations = String::new();
    for t in TYPES {
        let Some(id) = t.uti.id() else { continue };
        let name = texts.description(t);
        // A program with the rank "Default" gets the type as soon as it is installed.
        // That is right for types nobody else opens, and for nothing else.
        let free = t.is_offered(System::Macos) && !matches!(t.uti, Uti::System(_));
        let rank = if free { "Default" } else { "Alternate" };
        let icon = t.icon().filter(|_| t.is_offered(System::Macos));
        document(&mut documents, &name, icon, rank, &[&id]);
        if !matches!(t.uti, Uti::System(_)) {
            declaration(&mut declarations, t, &id, &name);
        }
    }
    // Everything can be dropped on the icon of the program to compress it.
    let anything = ["public.data", "public.folder", "public.volume"];
    document(&mut documents, "File or folder", None, "None", &anything);
    let power = escape(texts.get("powerUsage"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!-- {COMMENT} -->\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>NSAppleEventsUsageDescription</key>\n\t<string>{power}</string>\n\
         \t<key>CFBundleDocumentTypes</key>\n\t<array>\n{documents}\t</array>\n\
         \t<key>UTImportedTypeDeclarations</key>\n\t<array>\n{declarations}\t</array>\n\
         </dict>\n</plist>\n"
    )
}

fn document(xml: &mut String, name: &str, icon: Option<&str>, rank: &str, types: &[&str]) {
    let icon = icon.map_or_else(String::new, |icon| {
        format!("\t\t\t<key>CFBundleTypeIconFile</key>\n\t\t\t<string>{icon}.icns</string>\n")
    });
    let _ = writeln!(
        xml,
        "\t\t<dict>\n{icon}\
         \t\t\t<key>CFBundleTypeName</key>\n\t\t\t<string>{}</string>\n\
         \t\t\t<key>CFBundleTypeRole</key>\n\t\t\t<string>Viewer</string>\n\
         \t\t\t<key>LSHandlerRank</key>\n\t\t\t<string>{rank}</string>\n\
         \t\t\t<key>LSItemContentTypes</key>\n\t\t\t{}\n\
         \t\t</dict>",
        escape(name),
        array(types),
    );
}

/// "Imported" means that the format belongs to somebody else, whose own declaration
/// would be preferred.
fn declaration(xml: &mut String, t: &FileType, id: &str, name: &str) {
    let parent = match t.kind {
        Kind::Disc => "public.disk-image",
        _ => "public.archive",
    };
    let extensions: Vec<&str> = t.last_extensions().collect();
    let mut tags = format!(
        "\t\t\t\t<key>public.filename-extension</key>\n\t\t\t\t{}\n",
        array(&extensions)
    );
    if let Some(mime) = t.mime().next() {
        let _ = write!(
            tags,
            "\t\t\t\t<key>public.mime-type</key>\n\t\t\t\t<string>{mime}</string>\n"
        );
    }
    let _ = writeln!(
        xml,
        "\t\t<dict>\n\
         \t\t\t<key>UTTypeIdentifier</key>\n\t\t\t<string>{id}</string>\n\
         \t\t\t<key>UTTypeDescription</key>\n\t\t\t<string>{}</string>\n\
         \t\t\t<key>UTTypeConformsTo</key>\n\t\t\t{}\n\
         \t\t\t<key>UTTypeTagSpecification</key>\n\t\t\t<dict>\n{tags}\t\t\t</dict>\n\
         \t\t</dict>",
        escape(name),
        array(&["public.data", parent]),
    );
}

fn array(strings: &[&str]) -> String {
    let strings: String = strings
        .iter()
        .map(|s| format!("<string>{s}</string>"))
        .collect();
    format!("<array>{strings}</array>")
}

/// Translations of `Info.plist`. The names of types are their own keys.
fn info_strings(texts: &Texts) -> String {
    let quote = |text: &str| format!("\"{}\"", text.replace('\\', r"\\").replace('"', r#"\""#));
    let program = quote(texts.program());
    let mut strings =
        format!("/* {COMMENT} */\nCFBundleDisplayName = {program};\nCFBundleName = {program};\n");
    let power = quote(texts.get("powerUsage"));
    let _ = writeln!(strings, "NSAppleEventsUsageDescription = {power};");
    let english = Texts::default();
    let mut seen = Vec::new();
    for t in TYPES.iter().filter(|t| t.uti != Uti::None) {
        let key = english.description(t);
        if !seen.contains(&key) {
            let _ = writeln!(
                strings,
                "{} = {};",
                quote(&key),
                quote(&texts.description(t))
            );
            seen.push(key);
        }
    }
    strings
}
