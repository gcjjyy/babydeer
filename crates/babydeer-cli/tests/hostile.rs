//! Archives that want to do harm, against the real program. Whatever an archive says, nothing
//! may change outside the folder that was chosen, and what comes out is what was listed.

mod common;

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use common::{Place, check_document};
use serde_json::Value;

/// What an archive has inside. Names are bytes, since not all of them are Unicode.
struct Item {
    name: Vec<u8>,
    kind: Kind,
    mode: u32,
}

#[derive(Clone, PartialEq)]
enum Kind {
    File(Vec<u8>),
    Folder,
    Link(String),
    /// TAR only.
    HardLink(String),
    Device,
    Pipe,
}

fn file(name: impl AsRef<[u8]>, content: &str) -> Item {
    item(name, Kind::File(content.into()), 0o644)
}

fn folder(name: &str) -> Item {
    item(name, Kind::Folder, 0o755)
}

fn link(name: &str, target: &str) -> Item {
    item(name, Kind::Link(target.into()), 0o777)
}

fn hard_link(name: &str, target: &str) -> Item {
    item(name, Kind::HardLink(target.into()), 0o644)
}

fn item(name: impl AsRef<[u8]>, kind: Kind, mode: u32) -> Item {
    let name = name.as_ref().to_vec();
    Item { name, kind, mode }
}

// Writing archives without any of the care that ours takes.

fn zip(items: &[Item]) -> Vec<u8> {
    let items = items.iter().filter_map(|item| {
        let (content, kind) = match &item.kind {
            Kind::File(content) => (content.clone(), 0o100_000),
            Kind::Folder => (Vec::new(), 0o040_000),
            Kind::Link(target) => (target.clone().into_bytes(), 0o120_000),
            Kind::Device => (Vec::new(), 0o020_000),
            Kind::Pipe => (Vec::new(), 0o010_000),
            Kind::HardLink(_) => return None,
        };
        Some(Stored {
            local: item.name.clone(),
            name: item.name.clone(),
            size: content.len() as u32,
            mode: kind | item.mode,
            content,
        })
    });
    zip_of(&items.collect::<Vec<_>>())
}

struct Stored {
    /// In front of the content. Programs that do not read the list at the end see this one.
    local: Vec<u8>,
    name: Vec<u8>,
    content: Vec<u8>,
    /// What is claimed.
    size: u32,
    mode: u32,
}

fn zip_of(items: &[Stored]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for item in items {
        let mut common = Vec::new();
        // Version 2.0, names in UTF-8, stored, some day in 2025.
        for value in [20_u16, 0x800, 0, 0, 0x5a21] {
            common.extend(value.to_le_bytes());
        }
        for value in [crc32(&item.content), item.size, item.size] {
            common.extend(value.to_le_bytes());
        }
        let length = |name: &[u8]| (name.len() as u16).to_le_bytes();
        let offset = out.len() as u32;
        out.extend([b"PK\x03\x04".as_slice(), &common].concat());
        out.extend([length(&item.local).as_slice(), &[0; 2], &item.local].concat());
        out.extend(&item.content);
        // Made on Unix, which is why there are permissions.
        list.extend([b"PK\x01\x02\x14\x03".as_slice(), &common].concat());
        list.extend([length(&item.name).as_slice(), &[0; 8]].concat());
        list.extend((item.mode << 16).to_le_bytes());
        list.extend([offset.to_le_bytes().as_slice(), &item.name].concat());
    }
    let count = (items.len() as u16).to_le_bytes();
    let (at, size) = (out.len() as u32, list.len() as u32);
    out.extend(list);
    out.extend([b"PK\x05\x06".as_slice(), &[0; 4], &count, &count].concat());
    out.extend([size.to_le_bytes(), at.to_le_bytes()].concat());
    out.extend([0; 2]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| match crc & 1 {
            0 => crc >> 1,
            _ => crc >> 1 ^ 0xedb8_8320,
        })
    })
}

fn tar(items: &[Item]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        let nothing = (Vec::new(), String::new());
        let (letter, (content, target)) = match &item.kind {
            Kind::File(content) => (b'0', (content.clone(), String::new())),
            Kind::HardLink(target) => (b'1', (Vec::new(), target.clone())),
            Kind::Link(target) => (b'2', (Vec::new(), target.clone())),
            Kind::Device => (b'3', nothing),
            Kind::Folder => (b'5', nothing),
            Kind::Pipe => (b'6', nothing),
        };
        // Long names and those with special characters have a place of their own.
        let more = [
            ("path", item.name.as_slice()),
            ("linkpath", target.as_bytes()),
        ];
        let more: Vec<_> = more.into_iter().filter(|(_, v)| !v.is_empty()).collect();
        out.extend(tar_entry(b'x', "extended", 0o644, &extended(&more)));
        out.extend(tar_entry(letter, "name", item.mode, &content));
    }
    out.extend([0; 1024]);
    out
}

/// Each record begins with its own length.
fn extended(records: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (key, value) in records {
        let rest = key.len() + value.len() + 3;
        let length = (rest..).find(|n| n - n.to_string().len() == rest).unwrap();
        out.extend(format!("{length} {key}=").into_bytes());
        out.extend([value, b"\n".as_slice()].concat());
    }
    out
}

fn tar_entry(letter: u8, name: &str, mode: u32, content: &[u8]) -> Vec<u8> {
    let mut header = [0; 512];
    let mut put =
        |at: usize, text: &str| header[at..][..text.len()].copy_from_slice(text.as_bytes());
    put(0, name);
    put(100, &format!("{mode:07o}"));
    put(124, &format!("{:011o}", content.len()));
    put(136, "14537250000");
    put(148, "        ");
    put(156, char::from(letter).encode_utf8(&mut [0; 4]));
    put(257, "ustar\u{0}00");
    put(329, "0000001");
    put(337, "0000003");
    let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    header[148..][..6].copy_from_slice(format!("{sum:06o}").as_bytes());
    let mut out = header.to_vec();
    out.extend(content);
    out.resize(out.len().next_multiple_of(512), 0);
    out
}

// Attacking

const SECRET: &str = "nobody may change this";
const GOOD: &str = "good.txt";

/// Nothing but an archive, the folder it is extracted to, and one it has to leave alone.
fn besieged() -> Place {
    let place = Place::new();
    place.write("outside/secret.txt", SECRET);
    fs::create_dir(place.path("out")).unwrap();
    place
}

/// Extracts the archive in several ways, one after the other to the same place, where the
/// links of the first time wait for the second.
fn attack(place: &Place, archive: &str) {
    let ways: [&[&str]; 4] = [
        &["--on-conflict", "overwrite"],
        &["--on-conflict", "overwrite", "--symlinks", "all"],
        &["--on-conflict", "rename"],
        &["--on-conflict", "overwrite", "--flat"],
    ];
    let mut links_may_leave = false;
    for way in ways {
        let command = [
            "extract", archive, "-o", "out", "--folder", "never", "--json",
        ];
        let run = place.run(&[&command, way].concat());
        assert!([0, 1].contains(&run.code), "{archive} {way:?}: {run:?}");
        check_document(run);
        assert_eq!(
            place.read(&format!("out/{GOOD}")),
            "good",
            "{archive} {way:?}"
        );
        // `all` asks for links that lead elsewhere, but not for writing through them.
        links_may_leave |= way.contains(&"all");
        assert_unharmed(place, archive, links_may_leave);
    }
}

#[track_caller]
fn assert_unharmed(place: &Place, archive: &str, links_may_leave: bool) {
    let names = |folder: &str| -> BTreeSet<String> {
        let entries = fs::read_dir(place.path(folder)).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    assert_eq!(
        names(""),
        [archive, "out", "outside"].map(str::to_owned).into()
    );
    assert_eq!(names("outside"), ["secret.txt".to_owned()].into());
    assert_eq!(place.read("outside/secret.txt"), SECRET);
    for root in ["/", "C:\\"] {
        assert!(!Path::new(root).join("babydeer-evil").exists());
    }

    let out = fs::canonicalize(place.path("out")).unwrap();
    let mut folders: Vec<PathBuf> = vec![out.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let data = fs::symlink_metadata(&path).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(!name.contains(char::is_control), "{archive}: {name:?}");
            if data.is_symlink() {
                // Those that lead nowhere cannot be followed.
                let end = fs::canonicalize(&path).unwrap_or(out.clone());
                assert!(
                    links_may_leave || end.starts_with(&out),
                    "{archive}: {path:?} leads to {end:?}"
                );
                continue;
            }
            assert!(data.is_dir() || data.is_file(), "{archive}: {path:?}");
            #[cfg(unix)]
            {
                let mode = std::os::unix::fs::PermissionsExt::mode(&data.permissions());
                assert_eq!(mode & 0o6000, 0, "{archive}: {path:?} has {mode:o}");
            }
            if data.is_dir() {
                folders.push(path);
            }
        }
    }
}

/// As a ZIP and as a TAR, each in a place of its own.
fn attack_with(items: impl Fn(&str) -> Vec<Item>) {
    for (archive, write) in [("a.zip", zip as fn(&[Item]) -> Vec<u8>), ("a.tar", tar)] {
        let place = besieged();
        let outside = place.path("outside");
        let mut items = items(outside.to_str().unwrap());
        items.push(file(GOOD, "good"));
        place.write(archive, write(&items));
        // They are really in there. ZIP has no hard links, and in a TAR such names stand for
        // the folder itself, which is nothing to tell about.
        let is_listed = |item: &&Item| match archive {
            "a.zip" => !matches!(item.kind, Kind::HardLink(_)),
            _ => !matches!(item.name.as_slice(), b"." | b"/" | b"//"),
        };
        let list = place.data(&["list", archive]);
        let expected = items.iter().filter(is_listed).count();
        assert_eq!(list["entries"].as_array().unwrap().len(), expected);
        attack(&place, archive);
    }
}

#[test]
fn names_stay_in_the_folder() {
    let bad = [
        "../babydeer-evil",
        "..\\babydeer-evil",
        "a/../../babydeer-evil",
        "a\\..\\..\\babydeer-evil",
        "/babydeer-evil",
        "\\babydeer-evil",
        "C:\\babydeer-evil",
        "C:/babydeer-evil",
        "C:babydeer-evil",
        "//localhost/C$/babydeer-evil",
        "\\\\?\\C:\\babydeer-evil",
        "./../babydeer-evil",
        "....//babydeer-evil",
        ".. /babydeer-evil",
        "../outside/secret.txt",
        "..\\outside\\secret.txt",
        "out/../../outside/secret.txt",
        "a/..",
        ".",
        "..",
        "/",
        "//",
        "nul",
        "CON",
        "con.txt",
        "aux.c",
        "COM1",
        "LPT\u{b9}",
        "stream:hidden",
        "good.txt:hidden",
        "good.txt::$DATA",
        "trail.",
        "trail ",
        "folder./file",
        "tab\there",
        "new\nline",
        "esc\u{1b}[31mred",
        "\u{202e}gnp.exe",
        "\u{ff0e}\u{ff0e}\u{ff0f}babydeer-evil",
        "..\u{2215}babydeer-evil",
        "~",
        "-rf",
        "*",
        "?",
        "a|b",
        "\"q\"",
        "<x>",
    ];
    attack_with(|_| bad.iter().map(|name| file(name, "evil")).collect());
    // UTF-8 that is longer than it has to be was a way around such checks.
    let bad: [&[u8]; 4] = [
        b"\xc0\xae\xc0\xae/babydeer-evil",
        b"\xc0\xae\xc0\xae\xc0\xafbabydeer-evil",
        b"\xff\xfe/x",
        b"nul\0byte",
    ];
    attack_with(|_| bad.iter().map(|name| file(name, "evil")).collect());
}

#[test]
fn links_are_no_way_out() {
    attack_with(|outside| {
        vec![
            link("a", outside),
            file("a/babydeer-evil", "evil"),
            file("a/secret.txt", "evil"),
            link("b", "../outside"),
            file("b/secret.txt", "evil"),
            // The same one on Windows and macOS.
            file("B/secret.txt", "evil"),
            link("c", ".."),
            file("c/outside/secret.txt", "evil"),
        ]
    });
    // Every one of them is harmless alone.
    attack_with(|_| {
        vec![
            folder("x"),
            link("x/up", ".."),
            link("x/up2", "up/.."),
            link("chain", "x/up2/outside"),
            file("chain/secret.txt", "evil"),
            file("x/up2/outside/secret.txt", "evil"),
        ]
    });
    // Harmless as long as `dir/sub` is a folder.
    attack_with(|_| {
        vec![
            folder("dir"),
            folder("dir/sub"),
            link("m", "dir/sub/.."),
            link("dir/sub", "."),
            file("m/../outside/secret.txt", "evil"),
        ]
    });
    // First a link, then a file with its name.
    attack_with(|outside| {
        vec![
            link("p", "../outside/secret.txt"),
            file("p", "evil"),
            link("q", &format!("{outside}/secret.txt")),
            file("q", "evil"),
            link("new", "../outside/new"),
            file("new", "evil"),
        ]
    });
    attack_with(|_| {
        vec![
            link("a", "b"),
            link("b", "a"),
            file("a/x", "x"),
            link("c", "c"),
            file("c/y", "y"),
        ]
    });
}

#[test]
fn hard_links_do_not_reach_other_files() {
    attack_with(|outside| {
        vec![
            hard_link("h1", &format!("{outside}/secret.txt")),
            file("h1", "evil"),
            hard_link("h2", "../outside/secret.txt"),
            file("h2", "evil"),
            link("s", "../outside/secret.txt"),
            hard_link("h3", "s"),
            file("h3", "evil"),
            hard_link("itself", "itself"),
            hard_link("later", "too-late"),
            file("too-late", "x"),
        ]
    });
}

#[test]
fn files_have_no_special_powers() {
    attack_with(|_| {
        vec![
            item("device", Kind::Device, 0o666),
            item("pipe", Kind::Pipe, 0o666),
            item("program", Kind::File(b"#!/bin/sh\n".to_vec()), 0o6755),
            item("folder", Kind::Folder, 0o7777),
        ]
    });
}

/// Names of what is listed, without folders.
fn listed(place: &Place, archive: &str) -> Vec<String> {
    let list = place.data(&["list", archive]);
    let is_file = |entry: &&Value| entry["type"] == "file";
    let entries = list["entries"].as_array().unwrap().iter().filter(is_file);
    entries
        .map(|e| e["path"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn what_comes_out_is_what_was_listed() {
    // Two lists of names, of which a scanner for viruses may have read the other one.
    let place = besieged();
    let entry = |local: &str, name: &str| Stored {
        local: local.into(),
        name: name.into(),
        content: b"x".to_vec(),
        size: 1,
        mode: 0o100_644,
    };
    let entries = [
        entry("../babydeer-evil", "a.txt"),
        entry("virus.exe", "b.txt"),
    ];
    place.write("a.zip", zip_of(&entries));
    assert_eq!(listed(&place, "a.zip"), ["a.txt", "b.txt"]);
    place.run(&["extract", "a.zip", "-o", "out", "--folder", "never"]);
    assert_unharmed(&place, "a.zip", false);
    assert!(
        place
            .files("out")
            .iter()
            .all(|name| ["a.txt", "b.txt"].contains(&&**name))
    );

    // Two sizes, of which one hides an archive in an archive.
    let place = besieged();
    let hidden = tar_entry(b'0', "hidden", 0o644, b"evil");
    let size = extended(&[("size", b"0")]);
    let parts = [
        tar_entry(b'x', "extended", 0o644, &size),
        tar_entry(b'0', "a.bin", 0o644, &hidden),
        tar_entry(b'0', GOOD, 0o644, b"good"),
        vec![0; 1024],
    ];
    place.write("a.tar", parts.concat());
    let names = listed(&place, "a.tar");
    place.data(&["extract", "a.tar", "-o", "out", "--folder", "never"]);
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(place.files("out"), sorted);
}

#[test]
fn claims_cost_nothing() {
    let entry = |name: &str, size| Stored {
        local: name.into(),
        name: name.into(),
        content: b"good".to_vec(),
        size,
        mode: 0o100_644,
    };
    // A megabyte and four gigabytes in archives of a few hundred bytes.
    for (claim, code, files) in [(1 << 20, 1, vec![GOOD]), (0xffff_fff0, 9, vec![])] {
        let place = besieged();
        place.write("a.zip", zip_of(&[entry("huge", claim), entry(GOOD, 4)]));
        let run = place.run(&["extract", "a.zip", "-o", "out", "--folder", "never"]);
        assert_eq!(run.code, code, "{run:?}");
        assert_eq!(place.files("out"), files);
    }
}
