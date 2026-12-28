//! Texts in XML files of a known form. None of them comes from somebody else, so
//! there is no need for a parser.

/// For text between and inside of tags.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The opposite of [`escape`].
#[cfg(any(target_os = "macos", test))]
pub fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}
