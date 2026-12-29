//! Images with raw sectors, their descriptions, and compressed images. All of them are
//! made here from an ISO image and some noise that stands for music.

mod common;

use std::{fs, io::Write, path::Path};

use babydeer_core::{Archive, Ctx, ErrorCode, format::OpenOptions, testing::Rng, testing::mutate};
use common::{contents, engine, fixture, listing, open, text};
use lzma_rust2::{LzmaOptions, LzmaWriter, filter::bcj::BcjWriter};

const SYNC: [u8; 12] = [0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0];
const RAW: usize = 2352;
const LEAD: usize = 150;

fn bcd(number: usize) -> u8 {
    (number / 10 * 16 + number % 10) as u8
}

/// A sector with everything that is on the disc. The checksums are left out.
fn sector(number: usize, mode: u8, data: &[u8]) -> Vec<u8> {
    let position = number + LEAD;
    let mut sector = SYNC.to_vec();
    sector.extend([position / 4500, position / 75 % 60, position % 75].map(bcd));
    sector.push(mode);
    if mode == 2 {
        sector.extend([0, 0, 8, 0, 0, 0, 8, 0]);
    }
    sector.extend(data);
    sector.resize(RAW, 0);
    sector
}

fn raw(iso: &[u8], first: usize, mode: u8) -> Vec<u8> {
    let sectors = iso.chunks(2048).enumerate();
    sectors
        .flat_map(|(i, data)| sector(first + i, mode, data))
        .collect()
}

fn with_subchannels(raw: &[u8]) -> Vec<u8> {
    raw.chunks(RAW)
        .flat_map(|s| [s, &[0x55; 96][..]].concat())
        .collect()
}

fn music(sectors: usize) -> Vec<u8> {
    Rng(5).bytes(sectors * RAW)
}

fn open_path(path: &Path) -> babydeer_core::Result<Archive> {
    engine().open(path, &OpenOptions::default(), &Ctx::default())
}

fn msf(sector: usize) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        sector / 4500,
        sector / 75 % 60,
        sector % 75
    )
}

/// Every image here has the files of the same ISO image.
fn check_files(archive: &mut Archive) {
    let contents = contents(archive);
    assert_eq!(text(&contents, "text.txt"), "compress me ".repeat(2000));
    assert_eq!(text(&contents, "deep/1/2/3/4/5/6/7/8/9/file.txt"), "deep\n");
}

#[test]
fn sectors_of_all_lengths_are_recognized() {
    let iso = fixture("rock-ridge.iso");
    let raw_2 = raw(&iso, 0, 2);
    let without_header = |raw: &[u8]| raw.chunks(RAW).flat_map(|s| s[16..].to_vec()).collect();
    let gap: Vec<u8> = (0..LEAD).flat_map(|_| sector(0, 1, &[0; 2048])).collect();
    let mut gap_and_disc = gap;
    for (i, sector) in gap_and_disc.chunks_mut(RAW).enumerate() {
        sector[12..15].copy_from_slice(&[0, bcd(i / 75), bcd(i % 75)]);
    }
    gap_and_disc.extend(raw(&iso, 0, 1));
    let images = [
        ("mode 1", raw(&iso, 0, 1)),
        ("mode 2", raw_2.clone()),
        ("subchannels", with_subchannels(&raw(&iso, 0, 1))),
        ("2336 bytes", without_header(&raw_2)),
        ("a gap in front", gap_and_disc),
    ];
    for (name, image) in images {
        let mut archive = open(image, "x.bin").unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(archive.info().format, "disc", "{name}");
        check_files(&mut archive);
    }
}

#[test]
fn data_tracks_on_disk_need_no_cue_or_mds() {
    let folder = tempfile::tempdir().unwrap();
    let data = raw(&fixture("rock-ridge.iso"), 0, 1);
    let full = with_subchannels(&data);
    for (name, bytes) in [("a.bin", &data), ("a.mdf", &data), ("b.mdf", &full)] {
        let path = folder.path().join(name);
        fs::write(&path, bytes).unwrap();
        let mut archive = open_path(&path).unwrap();
        assert_eq!(archive.info().format, "disc");
        check_files(&mut archive);
    }
    let other = folder.path().join("other.bin");
    fs::write(&other, [0; RAW * 20]).unwrap();
    assert!(open_path(&other).is_err());
    let text = folder.path().join("text.i00");
    fs::write(&text, b"not a disc").unwrap();
    assert_eq!(
        open_path(&text).err().unwrap().code(),
        ErrorCode::UnsupportedFormat
    );
}

#[test]
fn a_cue_sheet_tells_where_the_music_is() {
    let folder = tempfile::tempdir().unwrap();
    let iso = fixture("rock-ridge.iso");
    let count = iso.len() / 2048;
    let sound = music(30);
    let image = [raw(&iso, 0, 1), sound.clone()].concat();
    fs::write(folder.path().join("Mix.bin"), image).unwrap();
    // The name is that of another computer, and in capital letters.
    let sheet = format!(
        "REM GENRE Test\r\nFILE \"C:\\Discs\\MIX.BIN\" BINARY\r\n\
         \x20 TRACK 01 MODE1/2352\r\n    INDEX 01 00:00:00\r\n\
         \x20 TRACK 02 AUDIO\r\n    TITLE \"One\"\r\n    PREGAP 00:02:00\r\n    INDEX 01 {}\r\n\
         \x20 TRACK 03 AUDIO\r\n    INDEX 00 {}\r\n    INDEX 01 {}\r\n",
        msf(count),
        msf(count + 10),
        msf(count + 12),
    );
    let sheet_path = folder.path().join("Mix.cue");
    fs::write(&sheet_path, sheet).unwrap();

    // It does not matter which of the files is opened.
    for name in ["Mix.cue", "Mix.bin"] {
        let mut archive = open_path(&folder.path().join(name)).unwrap();
        assert_eq!(archive.info().volumes.len(), 2, "{name}");
        check_files(&mut archive);
        let contents = contents(&mut archive);
        // The gap in front of the third track belongs to the second one.
        for (track, start, end) in [(2, 0, 12), (3, 12, 30)] {
            let wav = contents[&format!("[AUDIO]/Track {track:02}.wav")]
                .as_ref()
                .unwrap();
            assert_eq!((&wav[..4], &wav[8..16]), (&b"RIFF"[..], &b"WAVEfmt "[..]));
            let len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
            assert_eq!(len, (end - start) * RAW);
            assert!(wav[44..] == sound[start * RAW..end * RAW], "track {track}");
        }
    }

    fs::remove_file(folder.path().join("Mix.bin")).unwrap();
    let error = open_path(&sheet_path).err().unwrap();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
}

/// Copies of music discs usually have a CUE sheet next to FLAC or WAV files.
#[test]
fn sheets_that_are_no_images_are_not_called_damaged() {
    let folder = tempfile::tempdir().unwrap();
    let sheet = "FILE \"a.wav\" WAVE\n TRACK 01 AUDIO\n INDEX 01 00:00:00\n";
    fs::write(folder.path().join("a.cue"), sheet).unwrap();
    let error = open_path(&folder.path().join("a.cue")).err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
}

/// The last tracks of an image that was cut off are lost, the others are not.
#[test]
fn a_cue_sheet_of_an_image_that_was_cut_off() {
    let folder = tempfile::tempdir().unwrap();
    let image = [raw(&fixture("rock-ridge.iso"), 0, 1), music(5)].concat();
    let count = image.len() / RAW;
    fs::write(folder.path().join("a.bin"), image).unwrap();
    let mut sheet = "FILE a.bin BINARY\n TRACK 01 MODE1/2352\n INDEX 01 00:00:00\n".to_owned();
    for (track, start) in [(2, count - 5), (3, count + 100), (4, count + 200)] {
        sheet += &format!(" TRACK {track:02} AUDIO\n INDEX 01 {}\n", msf(start));
    }
    let path = folder.path().join("a.cue");
    fs::write(&path, sheet).unwrap();
    assert_eq!(open_path(&path).err().unwrap().code(), ErrorCode::Truncated);
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let mut archive = engine().open(&path, &options, &Ctx::default()).unwrap();
    assert!(archive.info().damaged);
    check_files(&mut archive);
    assert_eq!(listing(&archive).last().unwrap(), "[AUDIO]/Track 02.wav");
}

/// Somebody has converted the image, but kept the sheet of the old one.
#[test]
fn a_sheet_for_other_sectors_does_no_harm() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("a.iso"), fixture("rock-ridge.iso")).unwrap();
    let sheet = "FILE a.iso BINARY\n TRACK 01 MODE1/2352\n INDEX 01 00:00:00\n";
    fs::write(folder.path().join("a.cue"), sheet).unwrap();
    for name in ["a.iso", "a.cue"] {
        check_files(&mut open_path(&folder.path().join(name)).unwrap());
    }
}

#[test]
fn music_with_the_other_byte_order_is_turned_round() {
    let folder = tempfile::tempdir().unwrap();
    let sound = music(5);
    fs::write(folder.path().join("a.bin"), &sound).unwrap();
    let sheet = "FILE a.bin MOTOROLA\n TRACK 01 AUDIO\n INDEX 01 00:00:00\n";
    fs::write(folder.path().join("a.cue"), sheet).unwrap();
    let mut archive = open_path(&folder.path().join("a.cue")).unwrap();
    let contents = contents(&mut archive);
    let wav = contents["Track 01.wav"].as_ref().unwrap();
    assert_eq!(wav.len(), 44 + sound.len());
    let turned: Vec<u8> = sound
        .chunks(2)
        .flat_map(|pair| [pair[1], pair[0]])
        .collect();
    assert!(wav[44..] == turned);
}

#[test]
fn a_ccd_file_describes_the_tracks() {
    let folder = tempfile::tempdir().unwrap();
    let iso = fixture("rock-ridge.iso");
    let count = iso.len() / 2048;
    let image = [raw(&iso, 0, 1), music(20)].concat();
    fs::write(folder.path().join("a.img"), image).unwrap();
    let mut sheet = "[CloneCD]\nVersion=3\n[Disc]\nTocEntries=3\n".to_owned();
    let entries = [(0xa2, 4, count + 20), (1, 4, 0), (2, 0, count)];
    for (i, (point, control, sector)) in entries.into_iter().enumerate() {
        sheet += &format!(
            "[Entry {i}]\nSession=1\nPoint=0x{point:02x}\nControl=0x{control:02x}\nPLBA={sector}\n"
        );
    }
    fs::write(folder.path().join("a.ccd"), sheet).unwrap();
    for name in ["a.ccd", "a.img"] {
        let mut archive = open_path(&folder.path().join(name)).unwrap();
        check_files(&mut archive);
        let found = listing(&archive);
        assert_eq!(found.last().unwrap(), "[AUDIO]/Track 02.wav");
    }
}

#[test]
fn an_mds_file_describes_the_tracks() {
    let folder = tempfile::tempdir().unwrap();
    let iso = fixture("rock-ridge.iso");
    let count = (iso.len() / 2048) as u32;
    let data = raw(&iso, 0, 1);
    let tracks_at = 88 + 24;
    let lengths_at = tracks_at + 2 * 80;
    let mut sheet = b"MEDIA DESCRIPTOR\x01\x03".to_vec();
    sheet.extend([0, 0, 1, 0]);
    sheet.resize(80, 0);
    sheet.extend(88u32.to_le_bytes());
    sheet.resize(88, 0);
    sheet.extend([0u32, count + 20].map(u32::to_le_bytes).concat());
    sheet.extend([1, 0, 2, 0, 1, 0, 2, 0, 0, 0, 0, 0]);
    sheet.extend((tracks_at as u32).to_le_bytes());
    for (i, (mode, first, at)) in [(0xaa, 0, 0), (0xa9, count, data.len())].iter().enumerate() {
        let mut track = [0; 80];
        (track[0], track[4]) = (*mode, i as u8 + 1);
        track[12..16].copy_from_slice(&(lengths_at as u32 + 8 * i as u32).to_le_bytes());
        track[16..18].copy_from_slice(&(RAW as u16).to_le_bytes());
        track[36..40].copy_from_slice(&first.to_le_bytes());
        track[40..48].copy_from_slice(&(*at as u64).to_le_bytes());
        sheet.extend(track);
    }
    sheet.extend([0, count, 0, 20].map(u32::to_le_bytes).concat());
    fs::write(folder.path().join("a.mds"), sheet).unwrap();
    fs::write(folder.path().join("a.mdf"), [data, music(20)].concat()).unwrap();
    for name in ["a.mds", "a.mdf"] {
        let mut archive = open_path(&folder.path().join(name)).unwrap();
        check_files(&mut archive);
        let found = listing(&archive);
        assert_eq!(found.last().unwrap(), "[AUDIO]/Track 02.wav");
    }
}

#[test]
fn an_mds_can_refer_to_a_split_dvd() {
    let folder = tempfile::tempdir().unwrap();
    let iso = fixture("udf-bridge.iso");
    let parts: Vec<_> = iso
        .chunks(96 * 2048)
        .enumerate()
        .map(|(i, data)| {
            let part = folder.path().join(format!("dvd.I{i:02}"));
            fs::write(&part, data).unwrap();
            part
        })
        .collect();
    // MDS 1.3 with a single data track and a file name in its footer.
    let mut sheet = vec![0; 208];
    sheet[..18].copy_from_slice(b"MEDIA DESCRIPTOR\x01\x03");
    sheet[20] = 1;
    sheet[80] = 88;
    sheet[92..96].copy_from_slice(&((iso.len() / 2048) as u32).to_le_bytes());
    sheet[96] = 1;
    sheet[98] = 1;
    sheet[100] = 1;
    sheet[102] = 1;
    sheet[108] = 112;
    sheet[112] = 0xaa;
    sheet[116] = 1;
    sheet[128..130].copy_from_slice(&2048u16.to_le_bytes());
    sheet[164] = 192;
    sheet[192] = 208;
    sheet.extend(b"*.I00\0");
    let mds = folder.path().join("dvd.mds");
    fs::write(&mds, &sheet).unwrap();
    for path in [&mds, &parts[0]] {
        let mut archive = open_path(path).unwrap();
        assert_eq!(archive.info().variant.as_deref(), Some("UDF 1.02"));
        assert!(archive.info().volumes.ends_with(&parts));
        assert_eq!(
            text(&contents(&mut archive), "text.txt"),
            "compress me ".repeat(2000)
        );
    }
    // An MDS can name a differently named sibling, even with an obsolete path.
    sheet.truncate(208);
    sheet.extend(b"D:\\images\\dvd.i00\0");
    let alias = folder.path().join("copy.mds");
    fs::write(&alias, &sheet).unwrap();
    assert!(open_path(&alias).unwrap().info().volumes.ends_with(&parts));
    // A false MDS length must not make another file a volume of this DVD.
    sheet[92..96].copy_from_slice(&((iso.len() / 2048 + 1) as u32).to_le_bytes());
    fs::write(&alias, sheet).unwrap();
    fs::write(folder.path().join("dvd.I04"), [0; 2048]).unwrap();
    assert_eq!(open_path(&alias).err().unwrap().code(), ErrorCode::Corrupt);
    fs::remove_file(parts.last().unwrap()).unwrap();
    assert_eq!(
        open_path(&mds).err().unwrap().code(),
        ErrorCode::MissingVolume
    );
}

/// The end of an NRG file: a disc with one data track and one with music, written at
/// once or one track after the other.
fn nrg(iso: &[u8], at_once: bool) -> Vec<u8> {
    let data = raw(iso, 0, 1);
    let sectors = (iso.len() / 2048) as u32;
    let gap = LEAD * RAW;
    let start = if at_once { gap } else { 0 };
    let mut image = [vec![0; start], data.clone(), music(20)].concat();
    let (first_end, end) = (start + data.len(), image.len());
    let chunk = |name: &[u8], content: Vec<u8>| {
        [name, &(content.len() as u32).to_be_bytes(), &content].concat()
    };
    let chunks_at = image.len() as u64;
    if at_once {
        let mut places = Vec::new();
        for (track, first) in [(0x01, 0), (0x02, sectors)] {
            places.extend([0x41, track, 1, 0]);
            places.extend(first.to_be_bytes());
        }
        image.extend(chunk(b"CUEX", places));
        let mut tracks = vec![0; 20];
        tracks.extend([1, 2]);
        for (mode, [gap, start, end]) in
            [(5, [0, start, first_end]), (7, [first_end, first_end, end])]
        {
            tracks.extend([0; 12]);
            tracks.extend((RAW as u16).to_be_bytes());
            tracks.extend([mode, 0, 0, 1]);
            tracks.extend([gap, start, end].map(|n| (n as u64).to_be_bytes()).concat());
        }
        image.extend(chunk(b"DAOX", tracks));
    } else {
        let mut tracks = Vec::new();
        for (mode, at, len, first) in [(5, 0, data.len(), 0), (7, data.len(), 20 * RAW, sectors)] {
            tracks.extend([at as u64, len as u64].map(u64::to_be_bytes).concat());
            tracks.extend([0, 0, 0, mode]);
            tracks.extend(first.to_be_bytes());
            tracks.extend([0; 8]);
        }
        image.extend(chunk(b"ETN2", tracks));
    }
    image.extend(chunk(b"SINF", vec![0, 0, 0, 2]));
    image.extend(chunk(b"END!", Vec::new()));
    image.extend(b"NER5");
    image.extend(chunks_at.to_be_bytes());
    image
}

#[test]
fn images_of_nero_can_be_read() {
    for at_once in [true, false] {
        let mut archive = open(nrg(&fixture("rock-ridge.iso"), at_once), "x.nrg").unwrap();
        check_files(&mut archive);
        let contents = contents(&mut archive);
        let wav = contents["[AUDIO]/Track 02.wav"].as_ref().unwrap();
        assert!(wav[44..] == music(20));
    }
}

/// An ISZ image in volumes of the given size, which use every way to store a block.
fn isz(iso: &[u8], volume_len: usize) -> Vec<Vec<u8>> {
    const BLOCK: usize = 8192;
    let disguise = |data: Vec<u8>| -> Vec<u8> {
        let key = b"IsZ!".iter().map(|b| !b).cycle();
        data.iter().zip(key).map(|(byte, key)| byte ^ key).collect()
    };
    let mut pointers = Vec::new();
    let mut ends = Vec::new();
    let mut data = Vec::new();
    for (i, block) in iso.chunks(BLOCK).enumerate() {
        let (kind, packed) = if block.iter().all(|&b| b == 0) {
            (0, Vec::new())
        } else if i % 3 == 0 {
            (1, block.to_vec())
        } else if i % 3 == 1 {
            let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
            encoder.write_all(block).unwrap();
            (2, encoder.finish().unwrap())
        } else {
            let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), Default::default());
            encoder.write_all(block).unwrap();
            let mut packed = encoder.finish().unwrap();
            packed[..3].fill(0);
            (3, packed)
        };
        let pointer = packed.len() as u32 | kind << 22;
        pointers.extend(&pointer.to_le_bytes()[..3]);
        data.extend(packed);
        ends.push(data.len());
    }
    let volumes: Vec<&[u8]> = data.chunks(volume_len).collect();
    let list_len = 24 * (volumes.len() + 1);
    let header = |number: usize| {
        let mut header = b"IsZ!".to_vec();
        header.extend([64, 1, 7, 0, 0, 0, 0, 8]);
        header.extend((iso.len() as u32 / 2048).to_le_bytes());
        header.extend([0; 9]);
        header.extend((ends.len() as u32).to_le_bytes());
        header.extend((BLOCK as u32).to_le_bytes());
        header.extend([3, number as u8]);
        header.extend(
            [64 + list_len, 64, 64 + list_len + pointers.len()]
                .map(|n| n as u32)
                .map(u32::to_le_bytes)
                .concat(),
        );
        header.resize(64, 0);
        header
    };
    let first_data = 64 + list_len + pointers.len();
    let mut list = Vec::new();
    let mut block = 0;
    for (number, volume) in volumes.iter().enumerate() {
        let (from, to) = (number * volume_len, number * volume_len + volume.len());
        let begins = |block: usize| block.checked_sub(1).map_or(0, |before| ends[before]);
        let first = block;
        while block < ends.len() && (begins(block) < to || number + 1 == volumes.len()) {
            block += 1;
        }
        let place = if number == 0 { first_data } else { 64 };
        let left = ends[block - 1].saturating_sub(to);
        list.extend(((place + volume.len()) as u64).to_le_bytes());
        let numbers = [block - first, first, place + begins(first) - from, left];
        list.extend(numbers.map(|n| (n as u32).to_le_bytes()).concat());
    }
    list.resize(list_len, 0);
    let (list, pointers) = (disguise(list), disguise(pointers.clone()));
    let volumes = volumes.iter().enumerate();
    volumes
        .map(|(number, volume)| match number {
            0 => [&header(0)[..], &list, &pointers, volume].concat(),
            _ => [&header(number)[..], volume].concat(),
        })
        .collect()
}

/// A DAA image in volumes of the given size, which use every way to store a block.
fn daa(iso: &[u8], volume_len: usize) -> Vec<Vec<u8>> {
    const BLOCK: usize = 1 << 14;
    /// Bits for the length in the table, enough for a block that is stored as it is.
    const LEN_BITS: usize = 14;
    let options = LzmaOptions::with_preset(1);
    let mut table = Vec::new();
    let mut data = Vec::new();
    for (i, block) in iso.chunks(BLOCK).enumerate() {
        let is_deflated = i % 3 == 1;
        let packed = if is_deflated {
            let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
            encoder.write_all(block).unwrap();
            encoder.finish().unwrap()
        } else if i % 3 == 2 || block.len() < BLOCK {
            let mut filter = BcjWriter::new_x86(Vec::new(), 0);
            filter.write_all(block).unwrap();
            let filtered = filter.finish().unwrap();
            let mut encoder = LzmaWriter::new_no_header(Vec::new(), &options, false).unwrap();
            encoder.write_all(&filtered).unwrap();
            encoder.finish().unwrap()
        } else {
            block.to_vec()
        };
        let packed = with_checksum(packed);
        let len = packed.len() - 5;
        table.extend((0..LEN_BITS).map(|bit| len >> bit & 1 != 0));
        table.push(is_deflated);
        data.extend(packed);
    }
    let bits = table.chunks(8);
    let table: Vec<u8> = bits
        .map(|bits| {
            bits.iter()
                .rev()
                .fold(0, |byte, &bit| byte << 1 | u8::from(bit))
        })
        .collect();

    let description = |kind: u32, data: &[u8]| {
        let len = data.len() as u32 + 8;
        [&kind.to_le_bytes()[..], &len.to_le_bytes(), data].concat()
    };
    let chunks: Vec<&[u8]> = data.chunks(volume_len).collect();
    let mut volumes = Vec::new();
    let list_len = if chunks.len() > 1 {
        16 + 5 * chunks.len()
    } else {
        0
    };
    let table_at = 76 + list_len;
    let data_at = table_at + table.len();
    let len_of = |(number, chunk): (usize, &&[u8])| match number {
        0 => data_at + chunk.len(),
        _ => 100 + chunk.len(),
    };
    let sizes: Vec<usize> = chunks.iter().enumerate().map(len_of).collect();
    let mut first = b"DAA".to_vec();
    first.resize(16, 0);
    // The highest byte does not belong to the position, and nor do most bits to the length.
    let numbers = [
        table_at as u32,
        0x110,
        data_at as u32 | 0x4d << 24,
        1,
        0,
        0xe635 << 16 | 1,
    ];
    first.extend(numbers.map(u32::to_le_bytes).concat());
    first.extend((iso.len() as u64).to_le_bytes());
    first.extend((sizes.iter().sum::<usize>() as u64).to_le_bytes());
    first.extend([
        1,
        0,
        0,
        0,
        0,
        (LEN_BITS as u8 - 10) << 3 | 1,
        1,
        options.get_props(),
    ]);
    first.extend(options.dict_size.to_le_bytes());
    first.resize(72, 0);
    let mut first = with_checksum(first);
    if list_len > 0 {
        let mut list = [chunks.len() as u32, 1].map(u32::to_le_bytes).concat();
        list.extend(
            sizes
                .iter()
                .flat_map(|size| size.to_le_bytes()[..5].to_vec()),
        );
        first.extend(description(2, &list));
    }
    first.extend(table);
    first.extend(chunks[0]);
    volumes.push(first);
    for (number, chunk) in chunks.iter().enumerate().skip(1) {
        let mut volume = b"DAA VOL".to_vec();
        volume.resize(16, 0);
        volume.extend(100u32.to_le_bytes());
        volume.resize(36, 0);
        let mut volume = with_checksum(volume);
        let mut own = [number as u32 + 1, number as u32]
            .map(u32::to_le_bytes)
            .concat();
        own.resize(52, 0);
        volume.extend(description(1, &own));
        volume.extend(*chunk);
        volumes.push(volume);
    }
    volumes
}

fn with_checksum(mut data: Vec<u8>) -> Vec<u8> {
    data.extend(crc32fast::hash(&data).to_le_bytes());
    data
}

/// Open the volumes with these names, from the first one and from another one.
fn check_volumes(volumes: &[Vec<u8>], name: impl Fn(usize) -> String) {
    let folder = tempfile::tempdir().unwrap();
    let path = |number| folder.path().join(name(number));
    assert!(volumes.len() > 2, "{}", volumes.len());
    for (number, volume) in volumes.iter().enumerate() {
        fs::write(path(number), volume).unwrap();
    }
    for number in [0, 1] {
        let mut archive = open_path(&path(number)).unwrap();
        assert_eq!(archive.info().volumes.len(), volumes.len());
        check_files(&mut archive);
    }
    fs::remove_file(path(1)).unwrap();
    let error = open_path(&path(0)).err().unwrap();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
}

#[test]
fn compressed_images_can_be_read() {
    let iso = fixture("rock-ridge.iso");
    for (format, make) in [("isz", isz as fn(&[u8], usize) -> _), ("daa", daa)] {
        let volumes: Vec<Vec<u8>> = make(&iso, usize::MAX);
        assert_eq!(volumes.len(), 1);
        let mut archive = open(volumes[0].clone(), "x").unwrap();
        assert_eq!(archive.info().format, format);
        check_files(&mut archive);

        let volumes = make(&iso, 9000);
        check_volumes(&volumes, |number| {
            format!("x.part{:02}.{format}", number + 1)
        });
        check_volumes(&volumes, |number| {
            format!("x.PART{:03}.{format}", number + 1)
        });
        let (letter, second) = if format == "isz" { ('i', 1) } else { ('d', 0) };
        let name = |number: usize| match number.checked_sub(1) {
            None => format!("x.{format}"),
            Some(number) => format!("x.{letter}{:02}", number + second),
        };
        check_volumes(&volumes, name);
        check_volumes(&volumes, |number| name(number).to_uppercase());
    }
}

#[test]
fn isz_and_plain_iso_can_share_a_stem() {
    let dir = tempfile::tempdir().unwrap();
    let iso = fixture("rock-ridge.iso");
    let path = |n| dir.path().join(format!("x.i{n:02}"));
    let first = dir.path().join("x.isz");
    fs::write(path(0), &iso).unwrap();
    let volumes = isz(&iso, 9000);
    fs::write(&first, &volumes[0]).unwrap();
    for (n, bytes) in volumes.iter().enumerate().skip(1) {
        fs::write(path(n), bytes).unwrap();
    }
    let mut archive = open_path(&path(0)).unwrap();
    assert_eq!(archive.info().volumes, [path(0)]);
    check_files(&mut archive);
    let mut archive = open_path(&path(1)).unwrap();
    assert_eq!(archive.info().format, "isz");
    check_files(&mut archive);
    drop(archive);
    fs::remove_file(&first).unwrap();
    assert_eq!(
        open_path(&path(1)).err().unwrap().code(),
        ErrorCode::MissingVolume
    );
}

#[test]
fn images_of_poweriso_can_be_read() {
    for name in ["deflate.daa", "lzma.daa"] {
        let mut archive = open(fixture(name), name).unwrap();
        assert_eq!(archive.info().format, "daa");
        check_files(&mut archive);
    }
    let error = open(fixture("encrypted.daa"), "x.daa").err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
    // The first volume alone, with a name that is no name of a file.
    let volume = daa(&fixture("rock-ridge.iso"), 9000).remove(0);
    let name = format!("x.part{}.daa", "0".repeat(70_000));
    let error = open(volume, &name).err().unwrap();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
}

/// Every block of a DAA image has a checksum, and so has its header.
#[test]
fn damage_in_a_daa_image_is_noticed() {
    let images = [
        fixture("deflate.daa"),
        fixture("lzma.daa"),
        daa(&fixture("rock-ridge.iso"), usize::MAX).remove(0),
    ];
    for image in images {
        let files = contents(&mut open(image.clone(), "x.daa").unwrap());
        for at in (0..image.len()).step_by(image.len() / 100) {
            let mut damaged = image.clone();
            damaged[at] ^= 1;
            let Ok(mut archive) = open(damaged, "x.daa") else {
                continue;
            };
            for (name, content) in contents(&mut archive) {
                if let Ok(content) = content {
                    assert_eq!(
                        files.get(&name).unwrap().as_ref().unwrap(),
                        &content,
                        "{at}"
                    );
                }
            }
        }
    }
}

#[test]
fn damaged_images_do_no_harm() {
    let engine = engine();
    let iso = fixture("boot.iso");
    mutate(&engine, &raw(&iso, 0, 2), "x.bin", 200);
    mutate(&engine, &isz(&iso, usize::MAX)[0], "x.isz", 400);
    let image = daa(&iso, usize::MAX).remove(0);
    mutate(&engine, &image, "x.daa", 100);
    // Other numbers in the header are only believed if its checksum is right.
    for at in 16..100 {
        for value in [0, 1, 0x7f, 0xff] {
            let mut damaged = image.clone();
            damaged[at] = value;
            let checksum = crc32fast::hash(&damaged[..72]);
            damaged[72..76].copy_from_slice(&checksum.to_le_bytes());
            if let Ok(mut archive) = open(damaged, "x.daa") {
                contents(&mut archive);
            }
        }
    }
    let image = nrg(&iso, true);
    mutate(&engine, &image, "x.nrg", 100);
    // Nearly all of the image is sectors, but its end is what matters.
    let start = image.len() - 400;
    for at in start..image.len() {
        for value in [0, 1, 0x7f, 0xff] {
            let mut damaged = image.clone();
            damaged[at] = value;
            if let Ok(mut archive) = open(damaged, "x.nrg") {
                contents(&mut archive);
            }
        }
    }
}

#[test]
fn cdspace_plain_data_track() {
    let image = fixture("cdspace.lcd");
    let mut disc = open(image.clone(), "unknown").unwrap();
    assert_eq!(disc.format().id, "lcd");
    assert_eq!(
        listing(&disc),
        listing(&open(fixture("rock-ridge.iso"), "original.iso").unwrap())
    );
    check_files(&mut disc);
    // The marker belongs to the container, never to the extracted content.
    let mut damaged = image.clone();
    damaged[4096 + 16 * 2049] = 0x43;
    assert!(open(damaged, "example.lcd").is_err());
    for at in [0x30, 0x934, 0x93c, 0x940, 0x948, 0x950] {
        let mut damaged = image.clone();
        damaged[at] ^= 1;
        assert!(open(damaged, "example.lcd").is_err());
    }
    let mut cut = image.clone();
    cut.pop();
    assert_eq!(
        open(cut, "example.lcd").unwrap_err().code(),
        ErrorCode::Truncated
    );
    mutate(&engine(), &image, "example.lcd", 80);
}

/// Extend the converter's header with a second track of silent CD-DA.
/// This is a generated test of the MMC and LCD tables, not a captured CD.
fn lcd_mixed(second_session: bool) -> Vec<u8> {
    let mut image = fixture("cdspace.lcd");
    let count = (image.len() - 4096) / 2049;
    let start = count + if second_session { 11400 } else { 0 };
    let frames = 20;
    let position = |sector| {
        let t = sector + LEAD;
        [(t / 4500) as u8, (t / 75 % 60) as u8, (t % 75) as u8]
    };
    let session = if second_session { 2 } else { 1 };
    let mut entry = |offset: usize, point, time: [u8; 3]| {
        image[offset..offset + 8].copy_from_slice(&[session, 0x10, 0, point, 0, 0, 0, 0]);
        image[offset + 8..offset + 11].copy_from_slice(&time);
    };
    if second_session {
        entry(0xc8, 0xa0, [2, 0, 0]);
        entry(0xd3, 0xa1, [2, 0, 0]);
        entry(0xde, 0xa2, position(start + frames));
        entry(0xe9, 2, position(start));
        image[0x9b] = 2;
        image[0x99] = 2 + 10 * 11;
    } else {
        entry(0xb2, 0xa2, position(start + frames));
        entry(0xc8, 2, position(start));
        image[0xaf] = 2;
        image[0x99] = 2 + 7 * 11;
    }
    let at = 4096 + count * 2048;
    let records = [
        at,
        start,
        frames,
        RAW,
        at + frames * RAW,
        start + frames,
        0,
        RAW,
    ];
    for (i, n) in records.into_iter().enumerate() {
        let offset = 0x944 + i * 4;
        image[offset..offset + 4].copy_from_slice(&(n as u32).to_le_bytes());
    }
    for _ in 0..frames {
        image.push(b'S');
        image.extend([0; RAW]);
    }
    image
}

#[test]
fn cdspace_mixed_tracks_and_sessions() {
    for second_session in [false, true] {
        let image = lcd_mixed(second_session);
        let mut disc = open(image.clone(), "mix.lcd").unwrap();
        assert_eq!(disc.format().id, "lcd");
        check_files(&mut disc);
        let contents = contents(&mut disc);
        let wav = contents["[AUDIO]/Track 02.wav"].as_ref().unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav[44..], vec![0; 20 * RAW]);
        // No guessed record locations or replacement audio on truncation.
        let mut cut = image;
        cut.pop();
        assert_eq!(
            open(cut, "mix.lcd").unwrap_err().code(),
            ErrorCode::Truncated
        );
    }

    let image = lcd_mixed(false);
    // Invalid MMC length, session, lead-out, audio flag, start in frames,
    // logical offset, sector count, size, and an unsupported storage tag.
    for pos in [
        0x99,
        0x9b,
        0xbc,
        0xc9,
        0xd2,
        0x944,
        0x94c,
        0x950,
        image.len() - RAW - 1,
    ] {
        let mut bad = image.clone();
        bad[pos] ^= 4;
        assert!(open(bad, "mix.lcd").is_err(), "at {pos:#x}");
    }
    let mut damaged = image;
    let at = damaged.len() - 8 * (RAW + 1);
    damaged[at] = b'C';
    let mut disc = open(damaged, "mix.lcd").unwrap();
    assert!(contents(&mut disc)["[AUDIO]/Track 02.wav"].is_err());
}

#[test]
fn cdspace_tagged_raw_sectors() {
    let mut image = fixture("cdspace.lcd");
    image.truncate(4096);
    let iso = fixture("rock-ridge.iso");
    let sectors = raw(&iso, 0, 1);
    let end = 4096 + sectors.len() as u32;
    image[0x944..0x948].copy_from_slice(&end.to_le_bytes());
    for at in [0x940, 0x950] {
        image[at..at + 4].copy_from_slice(&(RAW as u32).to_le_bytes());
    }
    for sector in sectors.chunks(RAW) {
        image.push(b'S');
        image.extend(sector);
    }
    check_files(&mut open(image.clone(), "raw.lcd").unwrap());
    image[4097] ^= 1;
    assert!(open(image, "raw.lcd").is_err());
}

#[test]
fn cdspace_companion_wave_named_in_a_cue_sheet() {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name);
    fs::write(path("Mix.lcd"), fixture("cdspace.lcd")).unwrap();
    let mut data = b"RIFF\0\0\0\0WAVEJUNK\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
    data.extend(b"\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data");
    data.extend((4 * RAW as u32).to_le_bytes());
    data.extend([0; 4 * RAW]);
    let size = (data.len() - 8) as u32;
    data[4..8].copy_from_slice(&size.to_le_bytes());
    fs::write(path("Mix.wav"), &data).unwrap();
    // A coincidental name alone is insufficient.
    let disc = open_path(&path("Mix.lcd")).unwrap();
    assert!(!listing(&disc).iter().any(|name| name.contains("[AUDIO]")));
    let cue = "FILE \"Mix.lcd\" BINARY\n TRACK 01 MODE1/2048\n INDEX 01 00:00:00\n\
               FILE \"Songs.WAV\" WAVE\n TRACK 02 AUDIO\n INDEX 01 00:00:00\n\
               TRACK 03 AUDIO\n INDEX 01 00:00:01\n";
    fs::write(path("Mix.cue"), cue).unwrap();
    assert_eq!(
        open_path(&path("Mix.cue")).unwrap_err().code(),
        ErrorCode::MissingVolume
    );
    fs::write(path("Songs.wav"), &data).unwrap();
    for name in ["Mix.lcd", "Mix.cue"] {
        let mut disc = open_path(&path(name)).unwrap();
        check_files(&mut disc);
        let files = contents(&mut disc);
        for (track, count) in [(2, 1), (3, 3)] {
            let wav = files[&format!("[AUDIO]/Track {track:02}.wav")]
                .as_ref()
                .unwrap();
            assert_eq!(wav[44..], vec![0; count * RAW]);
        }
        assert!(!disc.info().volumes.contains(&path("Songs.wav")));
    }
    for index in [4, 16, 36, 52] {
        let mut broken = data.clone();
        broken[index] ^= 1;
        fs::write(path("Songs.wav"), broken).unwrap();
        assert!(open_path(&path("Mix.cue")).is_err(), "at {index}");
    }
}
