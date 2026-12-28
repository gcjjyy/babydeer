//! What the archive window can find and show without starting another program.
mod common;
#[path = "common/desktop.rs"]
mod support;

use babydeer_app::desktop::Preview;
use babydeer_core::testing::TestBox;
use common::{FILE, Place};
use serde_json::json;
use support::{desktop, from_window};

#[test]
fn search_matches_content_and_size_together() {
    let place = Place::new();
    let (desktop, _) = desktop(&place.app);
    let path = place.archive(
        "a.tbox",
        &[
            ("a.txt", "needle"),
            ("b.txt", "한글 Needle"),
            ("c.txt", "other contents"),
            ("d.txt", "needle much too long"),
        ],
    );
    let id = desktop
        .open(&from_window(json!({"path":path,"password":null})))
        .unwrap()
        .id;
    let search = from_window(json!({
        "text":"*.txt","folder":"","content":"NEEDLE","minSize":7,"maxSize":14
    }));
    let found = desktop.search(id, &search).unwrap();
    assert_eq!(found.rows.len(), 1);
    assert_eq!(found.rows[0].path, "b.txt");
}

#[test]
fn search_continues_past_ten_thousand_results() {
    let place = Place::new();
    let (desktop, _) = desktop(&place.app);
    let names: Vec<_> = (0..10_003).map(|n| format!("{n}.txt")).collect();
    let mut entries: Vec<_> = names.iter().map(|n| (n.as_str(), "")).collect();
    entries.insert(0, ("other.png", ""));
    let path = place.archive("many.tbox", &entries);
    let id = desktop
        .open(&from_window(json!({"path":path,"password":null})))
        .unwrap()
        .id;
    let first = from_window(json!({"text":"*.txt","folder":""}));
    let found = desktop.search(id, &first).unwrap();
    assert!(found.truncated);
    assert_eq!(found.next, Some(10_001));
    let second = from_window(json!({"text":"*.txt","folder":"","offset":found.next}));
    let more = desktop.search(id, &second).unwrap();
    assert!(!more.truncated);
    assert_eq!(found.rows.len() + more.rows.len(), 10_003);
    assert_eq!(more.rows[0].path, "10000.txt");
}

#[test]
fn pdf_text_stays_in_the_preview() {
    let place = Place::new();
    let (desktop, host) = desktop(&place.app);
    let pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nstream\nBT (Hello world) Tj ET\nendstream\nendobj\n%%EOF";
    let path = place.write("doc.tbox", TestBox::build(&[("test.pdf", FILE, pdf)]));
    let id = desktop
        .open(&from_window(json!({"path":path,"password":null})))
        .unwrap()
        .id;
    let found = desktop
        .search(id, &from_window(json!({"content":"World"})))
        .unwrap();
    assert_eq!(found.rows.len(), 1);
    let preview = desktop.preview(id, "test.pdf").unwrap();
    assert!(matches!(preview, Preview::Text {text, ..} if text.contains("Hello world")));
    assert!(host.opened().is_empty());
}

#[test]
fn office_previews_read_only_document_parts() {
    use babydeer_core::{Ctx, ops::CreateRequest};
    let place = Place::with_all_formats();
    let engine = babydeer_formats::engine();
    let (desktop, host) = desktop(&place.app);
    let make = |path: &str, folder: &str| {
        let request = CreateRequest {
            output: place.path(path),
            inputs: vec![place.path(folder)],
            format: Some("zip".into()),
            ..CreateRequest::default()
        };
        engine.create_from_files(&request, &Ctx::default()).unwrap();
        std::fs::read(request.output).unwrap()
    };
    place.write(
        "word/document.xml",
        "<w:p><w:r><w:t>아기사슴 &amp; &lt;script&gt;</w:t></w:r></w:p>",
    );
    place.write("word/comments.xml", "<w:t>not part of the body</w:t>");
    let word = make("letter.docx", "word");
    place.write("ppt/slides/slide1.xml", "<a:p><a:t>First slide</a:t></a:p>");
    let slides = make("slides.pptx", "ppt");
    place.write("xl/sharedStrings.xml", "<sst><si><t>Price</t></si></sst>");
    place.write(
        "xl/worksheets/sheet1.xml",
        r#"<row><c t="s"><v>0</v></c><c><v>12</v></c></row>"#,
    );
    let sheet = make("table.xlsx", "xl");
    let path = place.write(
        "office.tbox",
        TestBox::build(&[
            ("letter.docx", FILE, &word),
            ("slides.pptx", FILE, &slides),
            ("table.xlsx", FILE, &sheet),
        ]),
    );
    let id = desktop
        .open(&from_window(json!({"path":path,"password":null})))
        .unwrap()
        .id;
    for (file, expected) in [
        ("letter.docx", "아기사슴 & <script>"),
        ("slides.pptx", "First slide"),
        ("table.xlsx", "Price\t12"),
    ] {
        let preview = desktop.preview(id, file).unwrap();
        assert!(
            matches!(preview, Preview::Text {text, ..} if text.trim() == expected),
            "{file}"
        );
    }
    assert!(host.opened().is_empty());
}

#[test]
fn searches_past_the_clipped_preview_and_accounts_for_unreadable_files() {
    let place = Place::new();
    let (desktop, _) = desktop(&place.app);
    let body = format!("{}[(needle)]", "x".repeat(512 << 10));
    let path = place.archive(
        "long.tbox",
        &[
            ("long.txt", &body),
            ("binary.png", "ignored"),
            ("bad.docx", "broken"),
        ],
    );
    let id = desktop
        .open(&from_window(json!({"path":path,"password":null})))
        .unwrap()
        .id;
    let preview = desktop.preview(id, "long.txt").unwrap();
    assert!(matches!(preview, Preview::Text {text, truncated:true} if !text.contains("needle")));
    let found = desktop
        .search(id, &from_window(json!({"content":"[(needle)]"})))
        .unwrap();
    assert_eq!(found.skipped, 2);
    assert_eq!(found.rows.len(), 1);
    assert_eq!(found.rows[0].path, "long.txt");
}

#[test]
fn content_scan_can_continue_after_a_batch_without_hits() {
    let place = Place::new();
    let (desktop, _) = desktop(&place.app);
    let names = (0..16).map(|i| format!("file{i}.pdf")).collect::<Vec<_>>();
    let mut entries = names
        .iter()
        .map(|s| (s.as_str(), "invalid"))
        .collect::<Vec<_>>();
    entries.push(("last.txt", "needle"));
    let path = place.archive("scan.tbox", &entries);
    let id = desktop
        .open(&from_window(json!({"path":path,"password":null})))
        .unwrap()
        .id;
    let mut request = from_window(json!({"content":"needle"}));
    let first = desktop.search(id, &request).unwrap();
    assert!(first.truncated && first.rows.is_empty());
    request.offset = first.next.unwrap();
    let second = desktop.search(id, &request).unwrap();
    assert_eq!(first.skipped + second.skipped, 16);
    assert_eq!(second.rows.len(), 1);
    assert_eq!(second.rows[0].path, "last.txt");
    assert!(!second.truncated);
}
