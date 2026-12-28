use std::{env, error::Error, fs, path::Path};

const CAPABILITY: &str = "capabilities/windows.json";
/// Made by `scripts/licences.mjs` when an installer is built.
const LICENCES: &str = "licences.txt";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={LICENCES}");
    let text = if Path::new(LICENCES).exists() {
        fs::read_to_string(LICENCES)?
    } else {
        fs::read_to_string("../../../LICENSE")?
    };
    fs::write(Path::new(&env::var("OUT_DIR")?).join(LICENCES), text)?;

    // Naming our commands here is what makes the access control apply to them.
    let capability: serde_json::Value = serde_json::from_str(&fs::read_to_string(CAPABILITY)?)?;
    let permissions = capability["permissions"].as_array().into_iter().flatten();
    // Tauri wants names that live as long as the program, and this one ends soon.
    let commands: Vec<&'static str> = permissions
        .filter_map(|permission| permission.as_str()?.strip_prefix("allow-"))
        .map(|command| &*command.replace('-', "_").leak())
        .collect();
    let manifest = tauri_build::AppManifest::new().commands(commands.leak());
    // Only the signed installer has an external-location identity package.
    println!("cargo:rerun-if-env-changed=BABYDEER_THUMBPRINT");
    let mut windows_manifest = include_str!("windows/app.manifest").to_owned();
    if env::var("CARGO_CFG_TARGET_OS")? == "windows"
        && env::var("BABYDEER_THUMBPRINT").is_ok_and(|s| !s.is_empty())
    {
        const IDENTITY: &str = "generated/explorer-identity.xml";
        println!("cargo:rerun-if-changed={IDENTITY}");
        let identity = fs::read_to_string(IDENTITY)?;
        windows_manifest =
            windows_manifest.replace("</assembly>", &format!("{identity}</assembly>"));
    }
    let windows = tauri_build::WindowsAttributes::new().app_manifest(windows_manifest);
    let attributes = tauri_build::Attributes::new()
        .app_manifest(manifest)
        .windows_attributes(windows);
    Ok(tauri_build::try_build(attributes)?)
}
