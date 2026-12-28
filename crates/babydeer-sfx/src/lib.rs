//! Self-extracting archives for Windows.
//!
//! Such an archive is a file of three parts: a program, the settings of whoever made
//! it ([`Config`]), and a ZIP, 7z, EGG or ALZ archive. The program is a target of this
//! crate, too. It has to be built first, for Windows, and gets into Baby Deer through the
//! environment variable `BABYDEER_SFX_STUB`. See `docs/SFX.md`.

mod config;

use std::sync::Arc;

use babydeer_core::{Error, Result, engine::program_end, source::SharedSource};

pub use config::{Config, KnownFolder, Launch, split_folder};

/// The program, if Baby Deer was built with it.
static PROGRAM: Option<&[u8]> = include!(concat!(env!("OUT_DIR"), "/program.rs"));

/// Formats the program can extract.
pub const FORMATS: [&str; 4] = ["zip", "7z", "egg", "alz"];

/// Whether the program has a decoder for an entry with this method, as in
/// [`Entry::method`](babydeer_core::Entry::method). To stay small, it has only those that
/// Baby Deer itself uses for these formats.
pub fn can_unpack(format: &str, method: &str) -> bool {
    // "LZMA2:24 BCJ", "AES-256 Deflate"
    let mut words = method.split([' ', ':']);
    match format {
        "zip" => words
            .next_back()
            .is_some_and(|name| matches!(name, "Store" | "Deflate")),
        "egg" | "alz" => true,
        "7z" => !words.any(|name| matches!(name, "Deflate64" | "Zstandard" | "Brotli" | "LZ4")),
        _ => false,
    }
}

/// Whether [`stub`] works in this build of Baby Deer.
pub fn is_available() -> bool {
    PROGRAM.is_some()
}

/// What to put in front of an archive to make it extract itself: program and settings.
pub fn stub(config: &Config) -> Result<SharedSource> {
    let program = PROGRAM.ok_or_else(|| {
        Error::unsupported_operation("this build of Baby Deer cannot make self-extracting programs")
    })?;
    with_program(program, config)
}

/// Like [`stub`], with another program.
pub fn with_program(program: &[u8], config: &Config) -> Result<SharedSource> {
    let settings = config.to_bytes()?;
    let stub: SharedSource = Arc::new([program, &settings].concat());
    // It looks for its settings where its headers say that it ends.
    if program_end(&stub) != Some(program.len() as u64) {
        return Err(Error::internal(
            "the program for self-extracting archives is not suitable",
        ));
    }
    Ok(stub)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rare_methods_are_not_for_the_program() {
        for (format, method) in [
            ("zip", "Deflate"),
            ("zip", "AES-256 Store"),
            ("7z", "LZMA2:24 BCJ"),
            ("7z", "PPMd AES-256"),
        ] {
            assert!(can_unpack(format, method), "{method}");
        }
        for (format, method) in [
            ("zip", "Deflate64"),
            ("zip", "AES-256 Zstandard"),
            ("7z", "BCJ Zstandard"),
            ("7z", "LZ4"),
        ] {
            assert!(!can_unpack(format, method), "{method}");
        }
    }
}
