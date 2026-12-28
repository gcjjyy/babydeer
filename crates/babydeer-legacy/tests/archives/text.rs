use babydeer_core::{Ctx, ErrorCode, format::Input};

use super::{engine, fixture, fixture_names, helpers, open, read_all};

type Content = (&'static str, usize, u32);
const NOISE: Content = ("noise.bin", 300, 0x29c4855f);
const RUNS: Content = ("runs.dat", 1009, 0xe6a358fc);

fn check(file: &str, format: &str, expected: &[Content]) {
    let data = fixture(&format!("text/{file}"));
    let mut archive = open(data, file, false).unwrap();
    assert_eq!(archive.format().id, format, "{file}");
    let found = helpers::contents(&mut archive);
    let expected: Vec<_> = expected
        .iter()
        .map(|&(name, size, crc)| (name.to_owned(), size, crc))
        .collect();
    assert_eq!(found, expected, "{file}");
}

#[test]
fn files_in_texts_are_found() {
    let folder = ("folder/noise.bin", NOISE.1, NOISE.2);
    check("several.uu", "uu", &[folder, RUNS]);
    check("noise.xxe", "xx", &[NOISE]);
    check("marked.b64", "mime", &[RUNS]);
    check("noise.bin.b64", "mime", &[NOISE]);
    check("single.yenc", "yenc", &[NOISE]);
    check("parts.yenc", "yenc", &[("한글.txt", 3002, 0x14cac933)]);
    check("mac.hqx", "binhex", &[RUNS]);
}

#[test]
fn enc_needs_uuencoded_data() {
    let mut archive = open(fixture("text/several.uu"), "letter.ENC", false).unwrap();
    assert_eq!(archive.format().id, "uu");
    assert_eq!(
        helpers::contents(&mut archive),
        [
            ("folder/noise.bin".into(), NOISE.1, NOISE.2),
            (RUNS.0.into(), RUNS.1, RUNS.2),
        ]
    );
    for data in [
        b"Salted__\0\xff\x01\x02".as_slice(),
        b"QUJD\n",
        b"begin 644 lines later\nwith the work\n",
    ] {
        let failure = open(data.to_vec(), "other.enc", false).unwrap_err();
        assert_eq!(failure.code(), ErrorCode::UnknownFormat);
    }
}

#[test]
fn messages_are_taken_apart() {
    let mut archive = helpers::open_fixture("text/mail.mim");
    let all = read_all(&mut archive);
    let names: Vec<_> = all.iter().map(|(entry, _)| entry.path.as_str()).collect();
    let expected = [
        "message-1.txt",
        "message-2.html",
        "noise.bin",
        "한글 이름.dat",
    ];
    assert_eq!(names, expected);
    let content = |i: usize| all[i].1.as_ref().unwrap();
    let text = "Two files are attached: 그림.\r\n";
    assert_eq!(content(0), text.as_bytes());
    assert_eq!(content(1), b"<p>Two files</p>\r\n");
    assert_eq!(crc32fast::hash(content(2)), NOISE.2);
    assert_eq!(crc32fast::hash(content(3)), RUNS.2);
}

#[test]
fn messages_that_are_cut_off_are_noticed() {
    let whole = fixture("text/mail.mim");
    let first = whole.windows(2).position(|w| w == b"--").unwrap();
    let last = whole.windows(2).rposition(|w| w == b"--").unwrap();
    for len in first + 40..last {
        let Ok(mut archive) = open(whole[..len].to_vec(), "x.mim", false) else {
            continue;
        };
        let all = read_all(&mut archive);
        assert!(all.iter().any(|(_, data)| data.is_err()), "{len}");
    }
}

#[test]
fn only_the_data_of_macintosh_files_is_kept() {
    let input = Input::from_source(std::sync::Arc::new(fixture("text/fork.hqx")), "fork.hqx");
    let ctx = Ctx::default();
    let mut archive = engine()
        .open_input(input, &Default::default(), &ctx)
        .unwrap();
    let expected = ("A:B notes".to_owned(), NOISE.1, NOISE.2);
    assert_eq!(helpers::contents(&mut archive), [expected]);
    assert_eq!(ctx.warnings()[0].code, "skipped_resource_fork");
}

#[test]
fn texts_without_a_telling_name() {
    let code = |text: &[u8], name: &str| {
        let opened = open(text.to_vec(), name, false);
        opened
            .map(|archive| archive.format().id)
            .map_err(|e| e.code())
    };
    let unknown = Err(ErrorCode::UnknownFormat);
    // The first line counts.
    let uu = b"begin 644 cat\n#0V%T\n`\nend\n";
    assert_eq!(code(uu, "x.txt"), Ok("uu"));
    let later = [&b"Hello,\n"[..], uu].concat();
    assert_eq!(code(&later, "x.txt"), unknown);
    assert_eq!(code(&later, "x.uue"), Ok("uu"));
    assert_eq!(
        code(b"begin 644 lines later\nwith the work\n", "x.txt"),
        unknown
    );
    assert_eq!(code(b"QUJD\n", "x.txt"), unknown);
    assert_eq!(code(&fixture("text/mail.mim"), "mail.txt"), unknown);
    assert_eq!(code(&fixture("text/mac.hqx"), "mac"), Ok("binhex"));
    // XX with the name of UU.
    assert_eq!(code(&fixture("text/noise.xxe"), "x.uue"), Ok("xx"));
    // The name alone is not enough either.
    let nothing = b"nothing in here";
    assert_eq!(code(nothing, "x.uue"), Err(ErrorCode::Corrupt));
}

/// The only file of a text.
fn read(text: &[u8], lenient: bool) -> Result<Vec<u8>, ErrorCode> {
    let mut archive = open(text.to_vec(), "x.uue", lenient).unwrap();
    let mut all = read_all(&mut archive);
    assert_eq!(all.len(), 1);
    all.remove(0).1.map_err(|e| e.code())
}

#[test]
fn files_sent_in_several_messages() {
    let line = |c: char| format!("M{}\n", c.to_string().repeat(60));
    let start = format!("begin 644 x\n{}{}", line('0'), line('1'));
    let end = format!("{}#0V%T\n`\nend\n", line('2'));
    let whole = read(format!("{start}{end}").as_bytes(), false).unwrap();
    assert_eq!(whole.len(), 45 * 3 + 3);
    let between = "--\nBYE\n\nFrom: A\nSUBJECT: X\n\n";
    let divided = format!("{start}{between}{end}");
    assert_eq!(read(divided.as_bytes(), false), Ok(whole.clone()));

    // One line that is not like the others is no end of a message.
    let broken = format!("{start}M000~~~{}\n{end}", "0".repeat(54));
    assert_eq!(read(broken.as_bytes(), false), Err(ErrorCode::Corrupt));
    assert_eq!(read(broken.as_bytes(), true), Ok(whole));
    // The end is missing.
    assert_eq!(read(start.as_bytes(), false), Err(ErrorCode::Truncated));
    assert_eq!(read(start.as_bytes(), true).unwrap().len(), 90);
}

#[test]
fn checksums_and_missing_parts_of_yenc() {
    let whole = fixture("text/parts.yenc");
    let mut changed = whole.clone();
    // In the data of the first part in the text.
    changed[300] = if changed[300] == b'a' { b'b' } else { b'a' };
    let last = whole.windows(8).rposition(|w| w == b"=ybegin ").unwrap();
    for (data, code) in [
        (&changed[..], ErrorCode::ChecksumMismatch),
        (&whole[..last], ErrorCode::MissingVolume),
    ] {
        let mut archive = open(data.to_vec(), "x.yenc", false).unwrap();
        let (_, content) = read_all(&mut archive).remove(0);
        assert_eq!(content.unwrap_err().code(), code);
    }
}

#[test]
fn binhex_behind_a_header_of_macbinary() {
    let mut header = b"\0\x09notes.hqx".to_vec();
    header.resize(65, 0);
    header.extend(b"TEXTBnHq");
    header.resize(128, 0);
    let data = [header, fixture("text/mac.hqx")].concat();
    for name in ["x.hqx", "x"] {
        let mut archive = open(data.clone(), name, false).unwrap();
        let expected = (RUNS.0.to_owned(), RUNS.1, RUNS.2);
        assert_eq!(helpers::contents(&mut archive), [expected]);
    }
}

#[test]
fn damaged_binhex_is_noticed() {
    let mut data = fixture("text/mac.hqx");
    let at = data.len() - 30;
    data[at] = if data[at] == b'0' { b'1' } else { b'0' };
    let mut archive = open(data, "x.hqx", false).unwrap();
    assert!(read_all(&mut archive).remove(0).1.is_err());
}

#[test]
fn damaged_input_does_no_harm() {
    for name in fixture_names("text") {
        helpers::mutate(&name, 250);
    }
}
