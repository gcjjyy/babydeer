//! What a download that went wrong leaves behind instead of an archive.

use crate::{
    error::{Error, ErrorCode, Result},
    source::{SharedSource, SourceExt},
};

/// The error that names the cause, if the file is of this kind.
pub(super) fn failed_download(source: &SharedSource) -> Result<Option<Error>> {
    let (code, message) = if source.size() == 0 {
        (ErrorCode::EmptyFile, "the file is empty")
    } else if is_web_page(&source.read_up_to_at(0, 1024)?) {
        (
            ErrorCode::WebPage,
            "the file is a web page and not an archive",
        )
    } else {
        return Ok(None);
    };
    Ok(Some(Error::new(code, message)))
}

/// Whether a page of HTML begins like this. A byte order mark, a declaration of XML
/// and comments may come first.
fn is_web_page(start: &[u8]) -> bool {
    let mut rest = start.strip_prefix(b"\xef\xbb\xbf").unwrap_or(start);
    loop {
        rest = rest.trim_ascii_start();
        let end: &[u8] = match rest {
            [b'<', b'!', b'-', b'-', ..] => b"-->",
            [b'<', b'?', ..] => b"?>",
            _ => break,
        };
        let Some(at) = rest.windows(end.len()).position(|w| w == end) else {
            return false;
        };
        rest = &rest[at + end.len()..];
    }
    [&b"<!doctype html"[..], b"<html", b"<head"]
        .iter()
        .any(|tag| {
            rest.get(..tag.len())
                .is_some_and(|r| r.eq_ignore_ascii_case(tag))
        })
}

#[cfg(test)]
mod tests {
    use super::is_web_page;

    #[test]
    fn web_pages_are_recognised() {
        for page in [
            "<!DOCTYPE html>\n<title>Sign in</title>",
            "\u{feff}\r\n <html lang=\"ko\">",
            "<!-- saved from the site --><!-- twice --> <!doctype HTML PUBLIC \"\">",
            "<?xml version=\"1.0\"?>\n<!DOCTYPE html>",
        ] {
            assert!(is_web_page(page.as_bytes()), "{page}");
        }
        for other in [
            "",
            "<",
            "<ht",
            "<!--",
            "<!-- <html> ",
            "<?xml version=\"1.0\"?><svg>",
            "a text about <html>",
            "PK\x03\x04<html>",
        ] {
            assert!(!is_web_page(other.as_bytes()), "{other}");
        }
    }
}
