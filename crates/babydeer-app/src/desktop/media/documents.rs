//! Text only. Never follow links, open embedded objects or pass documents to a renderer.
mod pdf;

use std::sync::Arc;

use babydeer_core::{
    CancelToken, Ctx, Engine, Limits,
    engine::Candidate,
    format::{Confidence, Input, OpenOptions},
};
use quick_xml::{Reader, XmlVersion, events::Event};

pub(super) const MAX_DOCUMENT: u64 = 16 << 20;
pub(super) const MAX_EXPANDED: usize = 8 << 20;
const MAX_PARTS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Document {
    Pdf,
    Word,
    Presentation,
    Sheet,
    Odf,
    Hangul,
}

impl Document {
    pub(super) fn of(name: &str) -> Option<Self> {
        Some(
            match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
                "pdf" => Self::Pdf,
                "docx" | "docm" => Self::Word,
                "pptx" | "pptm" => Self::Presentation,
                "xlsx" | "xlsm" => Self::Sheet,
                "odt" | "ods" | "odp" => Self::Odf,
                "hwpx" => Self::Hangul,
                _ => return None,
            },
        )
    }

    /// The shared string table comes before the sheets that refer to it.
    fn part(self, path: &str) -> Option<(bool, u32)> {
        let number = |prefix| {
            path.strip_prefix(prefix)?
                .strip_suffix(".xml")?
                .parse()
                .ok()
        };
        let index = match self {
            Self::Word if path == "word/document.xml" => 0,
            Self::Sheet if path == "xl/sharedStrings.xml" => return Some((false, 0)),
            Self::Sheet => number("xl/worksheets/sheet")?,
            Self::Presentation => number("ppt/slides/slide")?,
            Self::Odf if path == "content.xml" => 0,
            Self::Hangul => number("Contents/section")?,
            _ => return None,
        };
        Some((true, index))
    }

    pub(super) fn text(
        self,
        engine: &Engine,
        bytes: Vec<u8>,
        cancel: CancelToken,
        limit: usize,
    ) -> Option<(String, bool)> {
        if bytes.len() as u64 > MAX_DOCUMENT {
            return None;
        }
        let ctx = Ctx::builder()
            .cancel(cancel)
            .limits(Limits {
                max_entries: Some(10_000),
                max_decoder_memory: Some(64 << 20),
                ..Limits::default()
            })
            .build();
        let mut out = Text {
            value: String::new(),
            left: limit.min(MAX_EXPANDED),
            clipped: false,
        };
        if self == Self::Pdf {
            pdf::read(&bytes, &mut out, &ctx)?;
        } else {
            let (handler, format) = engine.format_by_id("zip")?;
            let candidate = Candidate {
                handler: Arc::clone(handler),
                format,
                confidence: Confidence::CERTAIN,
            };
            let input = Input::from_source(Arc::new(bytes), "document.zip");
            let mut archive = engine
                .open_as(&candidate, input, &OpenOptions::default(), &ctx)
                .ok()?;
            let mut parts: Vec<_> = archive
                .entries()
                .iter()
                .filter(|entry| entry.is_file() && !entry.encrypted)
                .filter_map(|entry| Some((self.part(&entry.path)?, entry.index)))
                .collect();
            parts.sort_unstable();
            let mut remaining = MAX_EXPANDED;
            let mut shared = Vec::new();
            for (n, ((body, _), index)) in parts.into_iter().enumerate() {
                if n >= MAX_PARTS || remaining == 0 || out.clipped {
                    out.clipped = true;
                    break;
                }
                let (xml, clipped) = archive.read_to_vec(index, remaining as u64, &ctx).ok()?;
                remaining = remaining.checked_sub(xml.len())?;
                let source = match std::str::from_utf8(&xml) {
                    Ok(source) => source,
                    // A part can end in the middle of a UTF-8 character at the byte limit.
                    Err(e) if clipped && e.error_len().is_none() => {
                        std::str::from_utf8(xml.get(..e.valid_up_to())?).ok()?
                    }
                    Err(_) => return None,
                };
                self.xml(source, body, &mut shared, &mut out, clipped)?;
                if clipped {
                    out.clipped = true;
                    break;
                }
                if body {
                    out.push("\n");
                }
            }
        }
        if out.value.trim().is_empty() {
            return None;
        }
        Some((out.value, out.clipped))
    }

    fn xml(
        self,
        source: &str,
        body: bool,
        shared: &mut Vec<String>,
        out: &mut Text,
        clipped: bool,
    ) -> Option<()> {
        let mut reader = Reader::from_str(source);
        let mut depth = 0usize;
        let mut text_depth = None;
        let mut cell_ref = false;
        let mut value = String::new();
        let mut shared_value = String::new();
        while !out.clipped {
            let event = match reader.read_event() {
                Ok(event) => event,
                Err(_) if clipped => break,
                Err(_) => return None,
            };
            match event {
                Event::Start(tag) => {
                    if depth >= 128 || tag.len() > 65536 {
                        return None;
                    }
                    depth += 1;
                    let name = tag.local_name();
                    match name.as_ref() {
                        "c" if self == Self::Sheet => {
                            cell_ref = tag
                                .try_get_attribute("t")
                                .ok()?
                                .and_then(|attr| {
                                    attr.normalized_value(XmlVersion::Implicit1_0).ok()
                                })
                                .is_some_and(|v| v == "s");
                        }
                        "p" | "h" if self == Self::Odf => text_depth = Some(depth),
                        "t" if self != Self::Odf => text_depth = Some(depth),
                        "v" if self == Self::Sheet => text_depth = Some(depth),
                        _ => {}
                    }
                }
                Event::Text(text) if text_depth.is_some() => value.push_str(&text.xml10_content()),
                Event::CData(text) if text_depth.is_some() => value.push_str(&text.xml10_content()),
                Event::GeneralRef(name) if text_depth.is_some() => {
                    value.push(match name.resolve_char_ref().ok()? {
                        Some(c) => c,
                        None => match &*name.xml10_content() {
                            "amp" => '&',
                            "lt" => '<',
                            "gt" => '>',
                            "apos" => '\'',
                            "quot" => '"',
                            _ => return None,
                        },
                    });
                }
                Event::End(tag) => {
                    if text_depth == Some(depth) {
                        if !body {
                            shared_value.push_str(&value);
                        } else if cell_ref {
                            let index = value.trim().parse::<usize>().ok()?;
                            out.push(shared.get(index)?);
                        } else {
                            out.push(&value);
                        }
                        text_depth = None;
                        value.clear();
                    }
                    match tag.local_name().as_ref() {
                        "si" if !body => {
                            if shared.len() >= 65536 {
                                out.clipped = true;
                                break;
                            }
                            shared.push(std::mem::take(&mut shared_value));
                        }
                        "c" if body && self == Self::Sheet => {
                            cell_ref = false;
                            out.push("\t");
                        }
                        "p" | "h" | "row" if body => out.push("\n"),
                        _ => {}
                    }
                    depth = depth.checked_sub(1)?;
                }
                Event::Empty(tag) if body => match tag.local_name().as_ref() {
                    "br" | "line-break" => out.push("\n"),
                    "tab" | "c" => out.push("\t"),
                    _ => {}
                },
                Event::DocType(_) => return None,
                Event::Eof => break,
                _ => {}
            }
        }
        Some(())
    }
}

/// Bound output independently of input. A single shared string can occur in many cells.
struct Text {
    value: String,
    left: usize,
    clipped: bool,
}

impl Text {
    fn push(&mut self, s: &str) {
        let len = s.floor_char_boundary(self.left.min(s.len()));
        if let Some(part) = s.get(..len) {
            self.value.push_str(part);
            self.left -= len;
        }
        self.clipped |= len < s.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_values_cannot_expand_past_the_text_limit() {
        let mut out = Text {
            value: String::new(),
            left: 6,
            clipped: false,
        };
        let xml = r#"<row><c t="s"><v>0</v></c><c t="s"><v>0</v></c></row>"#;
        Document::Sheet
            .xml(xml, true, &mut vec!["한".into()], &mut out, false)
            .unwrap();
        assert_eq!(out.value, "한\t");
        assert!(out.clipped);
    }

    #[test]
    fn rejects_external_entities_and_deep_nesting() {
        let mut out = Text {
            value: String::new(),
            left: 1024,
            clipped: false,
        };
        for xml in [
            "<!DOCTYPE root SYSTEM 'file:///tmp/example'><t>&external;</t>",
            &"<p>".repeat(129),
        ] {
            assert!(
                Document::Word
                    .xml(xml, true, &mut Vec::new(), &mut out, false)
                    .is_none()
            );
        }
    }
}
