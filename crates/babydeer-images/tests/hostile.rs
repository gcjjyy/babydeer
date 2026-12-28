//! Images that were made to use up the time or the memory of whoever opens them, and
//! numbers that are far too large.

mod common;

use std::{fs, io::Read};

use babydeer_core::{
    Archive, Ctx, Entry, ErrorCode, Limits, Metadata, Result,
    format::OpenOptions,
    reader::{Flow, Selection},
    testing::Rng,
    writer::{CreateOptions, EntryData, NewEntry},
};
use common::{contents, engine, fixture, listing, open, open_with};

fn lenient() -> OpenOptions {
    OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    }
}

fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
    image[at..at + bytes.len()].copy_from_slice(bytes);
}

/// A file of exFAT whose clusters form a loop. The volume claims to be huge.
#[test]
fn a_loop_of_clusters_ends() {
    const SIZE: u64 = 1 << 40;
    let mut image = vec![0; 64 << 10];
    put(&mut image, 3, b"EXFAT   ");
    // Table, its length, first cluster, clusters, root folder.
    for (at, number) in [(80, 24u32), (84, 8), (88, 64), (92, 0xffff_fff0), (96, 2)] {
        put(&mut image, at, &number.to_le_bytes());
    }
    put(&mut image, 108, &[9, 0]);
    let chain = [(2u32, u32::MAX), (4, 6), (6, 4)];
    for (cluster, next) in chain {
        let at = 24 * 512 + 4 * cluster as usize;
        put(&mut image, at, &next.to_le_bytes());
    }
    let mut set = [0; 96];
    set[..2].copy_from_slice(&[0x85, 2]);
    set[32..36].copy_from_slice(&[0xc0, 1, 0, 1]);
    put(&mut set, 40, &SIZE.to_le_bytes());
    put(&mut set, 52, &4u32.to_le_bytes());
    put(&mut set, 56, &SIZE.to_le_bytes());
    set[64..68].copy_from_slice(&[0xc1, 0, b'a', 0]);
    let sum = set
        .iter()
        .enumerate()
        .filter(|(at, _)| !matches!(at, 2 | 3));
    let sum = sum.fold(0u16, |sum, (_, &b)| {
        sum.rotate_right(1).wrapping_add(b.into())
    });
    put(&mut set, 2, &sum.to_le_bytes());
    put(&mut image, 64 * 512, &set);

    // The checksum of the first sectors is wrong.
    let mut archive = open_with(image, "x.img", &lenient()).unwrap();
    assert_eq!(listing(&archive), ["a"]);
    assert!(contents(&mut archive)["a"].is_err());
}

/// Every folder has a cluster of its own, followed by those of all the others.
#[test]
fn folders_that_share_clusters_are_refused() {
    const FOLDERS: usize = 400;
    const SHARED: usize = 400;
    const CLUSTERS: usize = 5000;
    let table_sectors = 20;
    let start = (1 + table_sectors) * 512 + FOLDERS.next_multiple_of(16) * 32;
    let mut image = vec![0; start + (FOLDERS + SHARED) * 512];
    put(&mut image, 0, &[0xeb, 0, 0x90]);
    put(&mut image, 11, &512u16.to_le_bytes());
    put(&mut image, 13, &[1, 1, 0, 1]);
    put(
        &mut image,
        17,
        &(FOLDERS.next_multiple_of(16) as u16).to_le_bytes(),
    );
    let sectors = 1 + table_sectors + FOLDERS / 16 + CLUSTERS;
    put(&mut image, 19, &(sectors as u16).to_le_bytes());
    put(&mut image, 21, &[0xf8, table_sectors as u8, 0]);
    put(&mut image, 510, &[0x55, 0xaa]);
    put(&mut image, 512, &[0xf8, 0xff, 0xff, 0xff]);
    let shared = 2 + FOLDERS;
    for cluster in 2..shared + SHARED {
        let next = match cluster {
            _ if cluster < shared => shared as u16,
            _ if cluster + 1 == shared + SHARED => 0xffff,
            _ => cluster as u16 + 1,
        };
        put(&mut image, 512 + 2 * cluster, &next.to_le_bytes());
    }
    for folder in 0..FOLDERS {
        let mut record = [0; 32];
        record[..12].copy_from_slice(format!("{folder:08}   \x10").as_bytes());
        put(&mut record, 26, &(folder as u16 + 2).to_le_bytes());
        put(&mut image, (1 + table_sectors) * 512 + folder * 32, &record);
    }
    // Deleted records.
    for record in image[start..].chunks_mut(32) {
        record[0] = 0xe5;
    }
    let error = open(image, "x.img").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
}

/// Correct the checksums of a structure of UDF.
fn seal(block: &mut [u8], covered: usize) {
    let crc = block[16..16 + covered].iter().fold(0u16, |crc, &byte| {
        (0..8).fold(crc ^ (u16::from(byte) << 8), |crc, _| {
            (crc << 1) ^ if crc & 0x8000 == 0 { 0 } else { 0x1021 }
        })
    });
    put(block, 8, &crc.to_le_bytes());
    put(block, 10, &(covered as u16).to_le_bytes());
    block[4] = 0;
    block[4] = block[..16].iter().fold(0, |sum, b| sum.wrapping_add(*b));
}

fn udf_files(image: &[u8]) -> Vec<usize> {
    let is_file = |at: &usize| image[*at..*at + 2] == [5, 1] && image[*at + 27] == 5;
    (0..image.len()).step_by(2048).filter(is_file).collect()
}

/// The list of the pieces of a file goes on in a block that refers to itself.
#[test]
fn a_loop_of_extents_ends() {
    let mut image = fixture("udf-bridge.iso");
    let files = udf_files(&image);
    let [file, list] = files[..2] else {
        panic!("{files:?}");
    };
    let number: [u8; 4] = image[list + 12..list + 16].try_into().unwrap();
    let extent = [(0xc000_0800u32).to_le_bytes(), number].concat();
    let attributes = u32::from_le_bytes(image[file + 168..][..4].try_into().unwrap());
    let block = &mut image[file..file + 2048];
    block[34] &= !7;
    put(block, 56, &(1u64 << 40).to_le_bytes());
    put(block, 172, &8u32.to_le_bytes());
    put(block, 176 + attributes as usize, &extent);
    seal(block, 160 + attributes as usize + 8);
    let block = &mut image[list..list + 2048];
    put(block, 0, &258u16.to_le_bytes());
    put(block, 20, &8u32.to_le_bytes());
    put(block, 24, &extent);
    seal(block, 16);
    // The entry of the other file is gone.
    let mut archive = open_with(image, "x.iso", &lenient()).unwrap();
    let contents = contents(&mut archive);
    assert!(contents.values().any(Result::is_err));
    assert!(contents.values().any(Result::is_ok));
}

/// The pieces of a file do not add up to its size. Nobody should get zeros instead.
#[test]
fn a_file_without_all_of_its_pieces_is_damaged() {
    let mut image = fixture("udf-bridge.iso");
    let file = udf_files(&image)[0];
    let block = &mut image[file..file + 2048];
    put(block, 56, &u64::MAX.to_le_bytes());
    let covered = u16::from_le_bytes([block[10], block[11]]).into();
    seal(block, covered);
    let mut archive = open(image, "x.iso").unwrap();
    let contents = contents(&mut archive);
    let damaged = contents.values().filter_map(|data| data.as_ref().err());
    let codes: Vec<_> = damaged.map(|error| error.code()).collect();
    assert_eq!(codes, [ErrorCode::Corrupt]);
    assert!(contents.len() > 1);
}

/// The place of the root folder in an ISO image.
fn root(image: &[u8]) -> usize {
    u32::from_le_bytes(image[0x8000 + 158..][..4].try_into().unwrap()) as usize * 2048
}

#[test]
fn holes_in_place_of_folders_are_noticed() {
    let mut image = fixture("korean.iso");
    let at = root(&image);
    image[at..at + 2048].fill(0);
    let error = open(image.clone(), "x.iso").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    assert!(
        open_with(image, "x.iso", &lenient())
            .unwrap()
            .info()
            .damaged
    );
}

/// A file that says it goes on in the next record, but there is none.
#[test]
fn a_file_without_its_last_piece_is_noticed() {
    let mut image = fixture("boot.iso");
    let at = root(&image);
    let mut record = at;
    let mut last = at;
    while image[record] != 0 {
        last = record;
        record += usize::from(image[record]);
    }
    image[last + 25] |= 0x80;
    let error = open(image.clone(), "x.iso").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    assert!(
        open_with(image, "x.iso", &lenient())
            .unwrap()
            .info()
            .damaged
    );
}

/// The names of Rock Ridge are announced at the very end of images of old programs.
#[test]
fn images_cut_off_in_front_of_the_announcement_keep_their_names() {
    let mut image = fixture("rock-ridge.iso");
    let names = listing(&open(image.clone(), "x.iso").unwrap());
    let at = root(&image);
    let end = at + usize::from(image[at]);
    image[at + 41..end].fill(0);
    let mut next = [0; 28];
    next[..4].copy_from_slice(b"CE\x1c\x01");
    next[4..8].copy_from_slice(&0xff_ffffu32.to_le_bytes());
    next[20] = 237;
    put(&mut image, at + 41, &next);
    let archive = open_with(image, "x.iso", &lenient()).unwrap();
    assert_eq!(listing(&archive), names);
}

/// genisoimage stores a distance of a whole day for times after 2037.
#[test]
fn impossible_time_zones_are_left_out() {
    let mut image = fixture("korean.iso");
    let modified = |image: &[u8]| {
        let archive = open(image.to_vec(), "x.iso").unwrap();
        archive.entries()[0].meta.modified.unwrap()
    };
    // All records of the tree of Joliet.
    let at = u32::from_le_bytes(image[0x8800 + 158..][..4].try_into().unwrap());
    let set_zone = |image: &mut [u8], zone| {
        let mut record = at as usize * 2048;
        while image[record] != 0 {
            image[record + 24] = zone;
            record += usize::from(image[record]);
        }
    };
    set_zone(&mut image, 0);
    let expected = modified(&image);
    set_zone(&mut image, 160);
    assert_eq!(modified(&image), expected);
}

#[test]
fn huge_numbers_in_descriptions_are_harmless() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.ccd");
    fs::write(folder.path().join("a.img"), vec![0; 2352 * 10]).unwrap();
    for (first, last) in [
        ("9000000000000000000", "9200000000000000000"),
        ("-9000000000000000000", "9000000000000000000"),
        ("-2147483648", "2147483647"),
    ] {
        let sheet = format!(
            "[CloneCD]\n[Entry 0]\nSession=1\nPoint=1\nControl=4\nPLBA={first}\n\
             [Entry 1]\nSession=1\nPoint=2\nControl=4\nPLBA={last}\n\
             [Entry 2]\nSession=1\nPoint=0xa2\nPLBA={last}\n"
        );
        fs::write(&path, sheet).unwrap();
        assert!(
            engine()
                .open(&path, &OpenOptions::default(), &Ctx::default())
                .is_err()
        );
    }

    let mut image = vec![0; 4096];
    image.extend(b"ETN2");
    image.extend(64u32.to_be_bytes());
    for first in [1u32, u32::MAX] {
        image.extend([0, u64::MAX].map(u64::to_be_bytes).concat());
        image.extend(0u32.to_be_bytes());
        image.extend(first.to_be_bytes());
        image.extend([0; 8]);
    }
    image.extend(b"END!\0\0\0\0NER5");
    image.extend(4096u64.to_be_bytes());
    assert!(open(image, "x.nrg").is_err());
}

fn limited(image: Vec<u8>, memory: u64) -> Result<Archive> {
    let limits = Limits {
        max_decoder_memory: Some(memory),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let input = babydeer_core::format::Input::from_source(std::sync::Arc::new(image), "x.iso");
    engine().open_input(input, &OpenOptions::default(), &ctx)
}

/// Long names of folders count again for everything in them.
#[test]
fn paths_do_not_exhaust_the_memory() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.iso");
    let ctx = Ctx::default();
    let engine = engine();
    let mut writer = engine
        .create(&path, Some("iso"), &CreateOptions::default(), true, &ctx)
        .unwrap();
    let deep = vec!["n".repeat(100); 100].join("/");
    for i in 0..500 {
        let entry = NewEntry {
            path: format!("{deep}/{i}"),
            meta: Metadata::default(),
            data: EntryData::Empty,
        };
        writer.add(entry, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap();
    let image = fs::read(&path).unwrap();
    assert_eq!(
        limited(image.clone(), 1 << 20).err().unwrap().code(),
        ErrorCode::LimitExceeded
    );
    assert_eq!(limited(image, 16 << 20).unwrap().entries().len(), 600);
}

/// Damage where something is stored, with checksums that are right nevertheless. Without
/// that nearly all changes would only show that checksums are checked.
#[test]
fn plausible_damage_does_no_harm() {
    const TRIES: u64 = 150;
    for name in [
        "rock-ridge.iso",
        "links.iso",
        "zisofs.iso",
        "sessions.iso",
        "boot.iso",
        "udf-bridge.iso",
        "write-once.udf",
        "rewritable.udf",
        "floppy.img",
        "exfat.img",
    ] {
        let mut sample = fixture(name);
        sample.truncate(1 << 20);
        let used: Vec<usize> = (0..sample.len())
            .step_by(16)
            .filter(|&at| sample[at..].iter().take(16).any(|&b| b != 0))
            .collect();
        for seed in 0..TRIES {
            let mut rng = Rng(seed);
            let mut image = sample.clone();
            for _ in 0..=rng.below(3) {
                let at = used[rng.below(used.len())] + rng.below(16);
                let len = [1, 1, 2, 4, 8][rng.below(5)].min(image.len() - at);
                let value = match rng.below(4) {
                    0 => rng.bytes(len),
                    1 => vec![0; len],
                    2 => vec![0xff; len],
                    _ => vec![image[at].wrapping_add(1); len],
                };
                put(&mut image, at, &value);
                let block = at / 2048 * 2048;
                if let Some(block) = image.get_mut(block..block + 2048)
                    && name.contains("udf")
                    && matches!(u16::from_le_bytes([block[0], block[1]]), 1..=9 | 256..=266)
                {
                    let covered = usize::from(u16::from_le_bytes([block[10], block[11]]));
                    seal(block, covered.min(2032));
                }
            }
            let options = if seed % 2 == 0 {
                lenient()
            } else {
                OpenOptions::default()
            };
            let start = std::time::Instant::now();
            if let Ok(mut archive) = open_with(image, name, &options) {
                let mut sink = |_: &Entry, data: &mut dyn Read| {
                    // Files of any size can consist of nothing but holes.
                    let _ = std::io::copy(&mut data.take(4 << 20), &mut std::io::sink());
                    Ok(Flow::Continue)
                };
                let reader = archive.reader();
                let _ = reader.read_entries(&Selection::All, &Ctx::default(), &mut sink);
            }
            let time = start.elapsed();
            assert!(time.as_secs() < 20, "{name}: {seed} takes {time:?}");
        }
    }
}
