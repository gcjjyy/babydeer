//! What the XML text of an image file says about the images.

use std::fmt::Write;

/// An image as its author describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Description {
    pub number: usize,
    pub name: String,
    text: String,
}

/// The descriptions of all images. The text is only searched for the few things that are
/// needed; whatever else it contains does not matter.
pub(super) fn descriptions(xml: &str) -> Vec<Description> {
    let mut all = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<IMAGE ") {
        rest = &rest[start..];
        let end = rest.find("</IMAGE>").unwrap_or(rest.len());
        let image;
        (image, rest) = rest.split_at(end);
        let head = image.split('>').next().unwrap_or_default();
        let number = head.split(['"', '\'']).nth(1);
        // The names shown by the setup are better than those for administrators.
        let content = |names: [&str; 2]| names.iter().find_map(|name| element(image, name));
        all.push(Description {
            number: number.and_then(|n| n.trim().parse().ok()).unwrap_or(0),
            name: content(["DISPLAYNAME", "NAME"]).unwrap_or_default(),
            text: content(["DISPLAYDESCRIPTION", "DESCRIPTION"]).unwrap_or_default(),
        });
    }
    all
}

/// For people: a line for each image.
pub(super) fn summary(all: &[Description]) -> Option<String> {
    let mut summary = String::new();
    for image in all.iter().filter(|image| !image.name.is_empty()) {
        if !summary.is_empty() {
            summary.push('\n');
        }
        let _ = match image.text.is_empty() || image.text == image.name {
            true => write!(summary, "{}. {}", image.number, image.name),
            false => write!(summary, "{}. {}: {}", image.number, image.name, image.text),
        };
    }
    (!summary.is_empty()).then_some(summary)
}

/// Microsoft encrypts images that are not public yet.
pub(super) fn is_encrypted(xml: &str) -> bool {
    element(xml, "ESD").is_some_and(|esd| esd.contains("<ENCRYPTED"))
}

/// The content of the first element with this name, without the spaces around it.
fn element(xml: &str, name: &str) -> Option<String> {
    let start = xml.find(&format!("<{name}>"))? + name.len() + 2;
    let content = xml.get(start..)?;
    let content = content[..content.find(&format!("</{name}>"))?].trim();
    if !content.contains('&') {
        return (!content.is_empty()).then(|| content.to_owned());
    }
    let mut text = content.to_owned();
    // The last one has to be last, because it can produce the others.
    for (escape, character) in [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&amp;", "&"),
    ] {
        text = text.replace(escape, character);
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_images() {
        let xml = "<WIM><IMAGE INDEX=\"1\"><NAME>One &amp;lt; two</NAME></IMAGE>\
            <IMAGE INDEX=\"2\"><NAME>core</NAME><DESCRIPTION>All</DESCRIPTION>\
            <DISPLAYNAME>Home</DISPLAYNAME></IMAGE><IMAGE INDEX=\"3\"></IMAGE></WIM>";
        let all = descriptions(xml);
        let names: Vec<_> = all
            .iter()
            .map(|image| (image.number, &image.name[..]))
            .collect();
        assert_eq!(names, [(1, "One &lt; two"), (2, "Home"), (3, "")]);
        assert_eq!(summary(&all).unwrap(), "1. One &lt; two\n2. Home: All");
        assert!(!is_encrypted(xml));
        assert!(is_encrypted(
            "<WIM><ESD><ENCRYPTED>1</ENCRYPTED></ESD></WIM>"
        ));
        assert_eq!(
            descriptions("<IMAGE INDEX=\"1"),
            [Description {
                number: 1,
                ..Description::default()
            }]
        );
    }
}
