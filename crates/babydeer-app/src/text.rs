//! Telling text from other data, and reading it in whatever encoding it has.

use babydeer_core::charset::{self, CodePage};

/// A text file, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    /// For example `utf-8` or `cp949`.
    pub encoding: String,
}

/// Data is judged by its beginning.
const SAMPLE_LEN: usize = 64 * 1024;

/// Decode a file or the beginning of one, or return `None` if it is no text.
///
/// `locale` is a hint for old encodings, which do not say what they are.
pub fn decode(data: &[u8], locale: Option<&str>) -> Option<Text> {
    let text = |text: String, encoding: &str| {
        Some(Text {
            text,
            encoding: encoding.to_owned(),
        })
    };
    if let Some(rest) = data.strip_prefix(b"\xef\xbb\xbf") {
        return text(
            String::from_utf8_lossy(complete_utf8(rest)).into_owned(),
            "utf-8",
        );
    }
    for (mark, big_endian) in [([0xff, 0xfe], false), ([0xfe, 0xff], true)] {
        if let Some(rest) = data.strip_prefix(&mark[..]) {
            let units = rest.as_chunks().0.iter().map(|&pair| {
                if big_endian {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                }
            });
            let decoded =
                char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER));
            return text(
                decoded.collect(),
                if big_endian { "utf-16be" } else { "utf-16le" },
            );
        }
    }
    let sample = &data[..data.len().min(SAMPLE_LEN)];
    if is_binary(sample) {
        return None;
    }
    if let Ok(decoded) = std::str::from_utf8(complete_utf8(data)) {
        return text(decoded.to_owned(), "utf-8");
    }
    let page = charset::detect(sample.split(|b| *b == b'\n'), locale);
    if page == CodePage::UTF_8 {
        // Only a line that was cut off can look like this.
        return text(String::from_utf8_lossy(data).into_owned(), "utf-8");
    }
    let decoded = page.decode(data);
    let broken = decoded
        .chars()
        .filter(|c| *c == char::REPLACEMENT_CHARACTER);
    // A few wrong bytes are normal in old files, many mean that it is no text.
    if broken.count() * 50 > decoded.chars().count() {
        return None;
    }
    text(decoded, &page.label())
}

/// Without a character that was cut in half at the end.
fn complete_utf8(data: &[u8]) -> &[u8] {
    match std::str::from_utf8(data) {
        Err(e) if e.error_len().is_none() => &data[..e.valid_up_to()],
        _ => data,
    }
}

fn is_binary(sample: &[u8]) -> bool {
    let control = |b: &&u8| matches!(b, 0x01..=0x08 | 0x0e..=0x1a | 0x1c..=0x1f);
    sample.contains(&0) || sample.iter().filter(control).count() * 100 > sample.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_read_in_its_encoding() {
        let korean = "안녕하세요. 아기사슴은 압축 프로그램입니다.\n".repeat(5);
        let utf16 = |swap: bool| -> Vec<u8> {
            let units = std::iter::once(0xfeff).chain(korean.encode_utf16());
            units
                .flat_map(|u| {
                    if swap {
                        u.to_be_bytes()
                    } else {
                        u.to_le_bytes()
                    }
                })
                .collect()
        };
        for (data, encoding) in [
            (korean.as_bytes().to_vec(), "utf-8"),
            ([b"\xef\xbb\xbf", korean.as_bytes()].concat(), "utf-8"),
            (CodePage::KOREAN.encode(&korean).unwrap(), "cp949"),
            (utf16(false), "utf-16le"),
            (utf16(true), "utf-16be"),
        ] {
            let found = decode(&data, Some("ko-KR")).unwrap();
            assert_eq!(
                (found.text, found.encoding.as_str()),
                (korean.clone(), encoding)
            );
        }
    }

    #[test]
    fn a_character_cut_in_half_is_left_out() {
        let data = "가나다".as_bytes();
        assert_eq!(decode(&data[..7], None).unwrap().text, "가나");
    }

    #[test]
    fn other_data_is_no_text() {
        let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        assert_eq!(decode(png, None), None);
        let mut noise = babydeer_core::testing::Rng(5).bytes(4000);
        noise.iter_mut().for_each(|b| *b = (*b).max(1));
        assert_eq!(decode(&noise, Some("ko")), None);
        assert_eq!(decode(b"", None).unwrap().text, "");
    }
}
