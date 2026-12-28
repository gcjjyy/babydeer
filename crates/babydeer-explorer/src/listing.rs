//! The preview host never opens a path or extracts an entry. Work solely from
//! what Explorer has already opened, and keep the preview small.

use std::sync::Arc;

use babydeer_core::{
    Ctx, Limits,
    display::visible,
    format::{Input, OpenOptions},
};

pub const MAX_INPUT: usize = 16 * 1024 * 1024;
const MAX_LINES: usize = 200;
const MAX_TEXT: usize = 24 * 1024;

pub fn preview(bytes: Vec<u8>) -> Option<String> {
    if bytes.len() > MAX_INPUT || bytes.is_empty() {
        return None;
    }
    let context = Ctx::builder()
        .threads(1)
        .limits(Limits {
            max_total_bytes: Some(64 * 1024 * 1024),
            max_decoder_memory: Some(32 * 1024 * 1024),
            max_entries: Some(4096),
            max_ratio: Some(100),
            ratio_of_announced: true,
            ..Limits::default()
        })
        .build();
    let options = OpenOptions {
        defer_listing: true,
        ..OpenOptions::default()
    };
    let input = Input::from_source(Arc::new(bytes), "");
    let mut archive = babydeer_formats::engine()
        .open_input(input, &options, &context)
        .ok()?;
    // Do not decompress a solid stream or ask for a password to list names.
    if !archive.reader().is_listed() {
        return None;
    }
    let mut text = format!(
        "{}  ·  {}\r\n\r\n",
        archive.format().name,
        archive.entries().len()
    );
    for (index, entry) in archive.entries().iter().enumerate() {
        if index >= MAX_LINES || entry.path.len() > 2048 || text.len() + entry.path.len() > MAX_TEXT
        {
            text.push('…');
            break;
        }
        let path = visible(&entry.path);
        if text.len() + path.len() > MAX_TEXT {
            text.push('…');
            break;
        }
        text.push_str(&path);
        if entry.is_dir() {
            text.push('/');
        }
        text.push_str("\r\n");
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_names_from_memory_without_reading_file_contents() {
        let data = include_bytes!("../../babydeer-zip/tests/fixtures/infozip.zip");
        let text = preview(data.to_vec()).unwrap();
        assert!(text.contains("folder/empty/\r\n"));
        assert!(text.contains("folder/run.sh\r\n"));
        assert!(!text.contains("#!"));
    }

    #[test]
    fn refuses_empty_corrupt_or_oversized_input() {
        assert_eq!(preview(Vec::new()), None);
        assert_eq!(preview(b"PK\x03\x04invalid".to_vec()), None);
        assert_eq!(preview(vec![0; MAX_INPUT + 1]), None);
    }
}
