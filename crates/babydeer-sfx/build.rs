//! Texts for the program, its icon and manifest, and the finished program for Baby Deer.

use std::{
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("texts.rs"), texts()).unwrap();
    fs::write(out.join("program.rs"), program()).unwrap();
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        resources(&out);
    }
}

/// `&[("en", &[("cancel", "Cancel"), ...]), ...]`. Other languages follow as soon as
/// somebody translates `sfx.json`.
fn texts() -> String {
    let locales = Path::new("../../locales");
    println!("cargo::rerun-if-changed={}", locales.display());
    let mut languages: Vec<PathBuf> = fs::read_dir(locales)
        .expect("the folder `locales`")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.join("sfx.json").is_file())
        .collect();
    languages.sort();
    let mut code = String::from("&[\n");
    for folder in &languages {
        let file = folder.join("sfx.json");
        let texts: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(&fs::read(&file).unwrap())
                .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let language = folder.file_name().unwrap().to_str().unwrap();
        writeln!(code, "({language:?}, &[").unwrap();
        for (key, text) in &texts {
            let text = text.as_str().unwrap_or_else(|| panic!("{key} is no text"));
            writeln!(code, "({key:?}, {text:?}),").unwrap();
        }
        code.push_str("]),\n");
    }
    code.push(']');
    code
}

/// `Some(include_bytes!("..."))`, or `None` in a build without the program.
fn program() -> String {
    const VARIABLE: &str = "BABYDEER_SFX_STUB";
    println!("cargo::rerun-if-env-changed={VARIABLE}");
    let Some(path) = env::var_os(VARIABLE).filter(|path| !path.is_empty()) else {
        return "None".into();
    };
    let path = PathBuf::from(path);
    println!("cargo::rerun-if-changed={}", path.display());
    let content = fs::read(&path);
    let content = content.unwrap_or_else(|e| panic!("{VARIABLE} = {}: {e}", path.display()));
    assert!(
        content.starts_with(b"MZ"),
        "{VARIABLE} = {} is not a program for Windows",
        path.display()
    );
    let path = fs::canonicalize(path).unwrap();
    format!("Some(include_bytes!({path:?}))")
}

fn resources(out: &Path) {
    println!("cargo::rerun-if-changed=resources");
    let number = |part: &str| env::var(format!("CARGO_PKG_VERSION_{part}")).unwrap();
    let numbers = ["MAJOR", "MINOR", "PATCH"].map(number).join(",");
    let folder = env::current_dir().unwrap().join("resources");
    // The compilers for resources do not agree on how to pass values on the command line.
    let description = fs::read_to_string("resources/program.rc")
        .unwrap()
        .replace("@NUMBERS@", &format!("{numbers},0"))
        .replace("@VERSION@", &env::var("CARGO_PKG_VERSION").unwrap())
        .replace("@FOLDER@", &folder.to_str().unwrap().replace('\\', "/"));
    let file = out.join("program.rc");
    fs::write(&file, description).unwrap();
    let result = embed_resource::compile_for(&file, ["babydeer-sfx"], embed_resource::NONE);
    if let Err(e) = result.manifest_required() {
        // Without them Windows takes some of the programs for installers, and buttons look
        // like thirty years ago. For checking the code it does not matter.
        assert!(env::var("PROFILE").unwrap() != "release", "{e}");
        println!("cargo::warning=the program gets no icon and no manifest: {e}");
    }
    if env::var("CARGO_CFG_TARGET_ENV").unwrap() == "msvc" {
        // Libraries come from the system folder, never from the folder with downloads
        // that the program was started in.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
