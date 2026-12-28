//! Embeds the translations the Rust side needs.

use std::{env, fmt::Write, fs, path::Path};

/// The pages of the desktop app load what they need by themselves. `archive` and `desktop`
/// are here for the dialogs and menus of the system.
const NAMESPACES: &[&str] = &[
    "archive", "cli", "common", "desktop", "errors", "formats", "help", "jobs", "kinds",
    "settings", "setup", "system", "units",
];

fn main() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../locales");
    println!("cargo::rerun-if-changed={}", root.display());

    let mut languages: Vec<String> = fs::read_dir(&root)
        .expect("the folder `locales`")
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    languages.sort();

    let mut code = String::from("&[\n");
    for language in &languages {
        writeln!(code, "    ({language:?}, &[").unwrap();
        for namespace in NAMESPACES {
            let path = root.join(language).join(format!("{namespace}.json"));
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            // Whitespace is for people; a mistake should stop the build.
            let value: serde_json::Value =
                serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            writeln!(code, "        ({namespace:?}, {:?}),", value.to_string()).unwrap();
        }
        code.push_str("    ]),\n");
    }
    code.push(']');
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("texts.rs");
    fs::write(out, code).unwrap();
}
