use std::{fs, io::Read, path::Path, sync::Arc};

use babydeer_core::{
    Ctx, ErrorCode, Limits, Result,
    engine::Archive,
    format::{Input, OpenOptions},
    testing::mutate,
};
use flate2::read::GzDecoder;

use super::{engine, fixture, open, read_all};

fn unpacked(name: &str) -> Vec<u8> {
    let packed = fixture(&format!("msi/{name}.gz"));
    let mut data = Vec::new();
    GzDecoder::new(&packed[..]).read_to_end(&mut data).unwrap();
    data
}

const FOLDER: &str = "Program Files/작은 프로그램";

/// Check the files that are in the cabinet.
fn check_files(archive: &mut Archive) {
    let all = read_all(archive);
    let content = |name: &str| {
        let path = format!("{FOLDER}/{name}");
        let (_, data) = all.iter().find(|(entry, _)| entry.path == path).unwrap();
        data.clone()
    };
    let data: Vec<u8> = (0..3000u32).map(|i| (i * i % 251) as u8).collect();
    assert_eq!(
        content("읽어 보세요.txt").unwrap(),
        b"Hello from a package.\n"
    );
    assert!(content("data.bin").unwrap() == data);
    assert_eq!(content("sub/alone.txt").unwrap(), b"alone\n");
    let error = content("sub/beside.txt").unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
}

fn open_path(path: &Path) -> Archive {
    engine()
        .open(path, &OpenOptions::default(), &Ctx::default())
        .unwrap()
}

#[test]
fn a_package_with_its_cabinet() {
    let mut archive = open(unpacked("inside.msi"), "x.msi", false).unwrap();
    assert_eq!(archive.format().id, "msi");
    let comment = archive.info().comment.clone();
    assert_eq!(comment.as_deref(), Some("작은 프로그램 1.2.3\nNobody"));
    check_files(&mut archive);

    let entries = archive.entries();
    let find = |path: String| entries.iter().find(|entry| entry.path == path);
    let read_me = find(format!("{FOLDER}/읽어 보세요.txt")).unwrap();
    assert_eq!(read_me.size, Some(22));
    assert_eq!(read_me.meta.dos_attributes.unwrap() & 1, 1);
    assert!(find("[Streams]/notes".to_owned()).is_some());
    assert!(find("[Streams]/[5]SummaryInformation".to_owned()).is_some());
    // Its files are there already.
    assert!(find("[Streams]/small.cab".to_owned()).is_none());
}

#[test]
fn a_cabinet_next_to_the_package() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.msi");
    fs::write(&path, unpacked("outside.msi")).unwrap();
    fs::write(folder.path().join("Small.CAB"), fixture("msi/small.cab")).unwrap();
    check_files(&mut open_path(&path));

    fs::remove_file(folder.path().join("Small.CAB")).unwrap();
    let mut archive = open_path(&path);
    let (missing, others): (Vec<_>, Vec<_>) = read_all(&mut archive)
        .into_iter()
        .partition(|(entry, _)| entry.path.starts_with(FOLDER) && entry.is_file());
    assert_eq!(missing.len(), 4);
    for (_, data) in missing {
        assert_eq!(data.unwrap_err().code(), ErrorCode::MissingVolume);
    }
    assert!(others.iter().all(|(_, data)| data.is_ok()));
}

/// The other files that are in place of the package.
#[test]
fn a_file_next_to_the_package() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.msi");
    fs::write(&path, unpacked("inside.msi")).unwrap();
    let place = folder.path().join(FOLDER).join("sub");
    fs::create_dir_all(&place).unwrap();
    fs::write(place.join("beside.txt"), "here").unwrap();
    // It is on the disk already, so there is nothing to unpack.
    check_files(&mut open_path(&path));
}

#[test]
fn streams_of_other_files() {
    let mut archive = open(unpacked("streams.cfb"), "x.doc", false).unwrap();
    assert_eq!(archive.format().id, "compound");
    let all = read_all(&mut archive).into_iter();
    let mut all: Vec<_> = all
        .map(|(entry, data)| (entry.path, data.unwrap()))
        .collect();
    all.sort();
    let large: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let expected = [
        ("Folder", Vec::new()),
        ("Folder/문서", large),
        ("[5]SummaryInformation", vec![7; 70]),
        ("empty", Vec::new()),
        ("small", b"a small stream".to_vec()),
    ];
    let expected = expected.map(|(name, data)| (name.to_owned(), data));
    for (found, expected) in all.iter().zip(&expected) {
        assert_eq!(found.0, expected.0);
        assert!(found.1 == expected.1, "{}", found.0);
    }
    assert_eq!(all.len(), expected.len());
}

#[test]
fn damaged_files() {
    let whole = unpacked("streams.cfb");
    let error = open(whole[..300].to_vec(), "x.doc", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);
    // This one has everything that describes it at its end.
    let mut package = unpacked("inside.msi");
    package.truncate(package.len() / 2);
    let error = open(package, "x.msi", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);

    // The list of folders goes on in itself.
    let mut data = whole;
    let sector = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    let size = 1 << data[30];
    let (table, folders) = (sector(76) as usize, sector(48));
    let at = (table + 1) * size + folders as usize * 4;
    data[at..at + 4].copy_from_slice(&folders.to_le_bytes());
    let error = open(data, "x.doc", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
}

/// A package made of nothing but its tables and other streams.
#[derive(Default)]
struct Builder {
    strings: Vec<Vec<u8>>,
    columns: Vec<[u16; 4]>,
    streams: Vec<(Vec<u16>, Vec<u8>)>,
}

impl Builder {
    fn string(&mut self, text: &[u8]) -> u16 {
        if text.is_empty() {
            return 0;
        }
        let place = self.strings.iter().position(|known| known == text);
        let place = place.unwrap_or_else(|| {
            self.strings.push(text.to_vec());
            self.strings.len() - 1
        });
        place as u16 + 1
    }

    /// All columns hold text, except for those of the numbers.
    fn table(&mut self, name: &str, columns: &[&str], rows: &[Vec<u16>]) {
        let table = self.string(name.as_bytes());
        for (number, column) in columns.iter().enumerate() {
            let kind = match *column {
                "LastSequence" | "Sequence" => 0x502,
                _ => 0xd48,
            };
            let column = self.string(column.as_bytes());
            self.columns
                .push([table, number as u16 + 0x8001, column, kind + 0x8000]);
        }
        let data = (0..columns.len()).flat_map(|column| rows.iter().map(move |row| row[column]));
        let data = data.flat_map(u16::to_le_bytes).collect();
        let name = [0x4840].into_iter().chain(name.encode_utf16()).collect();
        self.streams.push((name, data));
    }

    fn finish(mut self) -> Vec<u8> {
        let columns: Vec<Vec<u16>> = self.columns.iter().map(|row| row.to_vec()).collect();
        self.table("_Columns", &["Table", "Number", "Name", "Type"], &columns);
        let mut pool = vec![0; 4];
        for text in &self.strings {
            if let upper @ 1.. = (text.len() >> 16) as u16 {
                pool.extend([[0, 0], upper.to_le_bytes()].concat());
            }
            pool.extend((text.len() as u16).to_le_bytes());
            pool.extend([1, 0]);
        }
        for (name, data) in [
            ("_StringPool", pool),
            ("_StringData", self.strings.concat()),
        ] {
            let name = [0x4840].into_iter().chain(name.encode_utf16()).collect();
            self.streams.push((name, data));
        }
        compound(&self.streams)
    }
}

/// A compound file in which each stream has its sectors one after the other.
fn compound(streams: &[(Vec<u16>, Vec<u8>)]) -> Vec<u8> {
    const SECTOR: usize = 512;
    const END: u32 = 0xffff_fffe;
    let mut next: Vec<u32> = Vec::new();
    let mut data = Vec::new();
    let mut add = |content: &[u8]| {
        let first = next.len() as u32;
        data.extend(content);
        data.resize(data.len().next_multiple_of(SECTOR), 0);
        next.extend(first + 1..=(data.len() / SECTOR) as u32);
        match next.last_mut() {
            Some(last) if !content.is_empty() => *last = END,
            _ => {}
        }
        first
    };
    let mut directory = Vec::new();
    let mut entry = |name: &[u16], kind: u8, links: [u32; 3], first: u32, size: usize| {
        let mut entry: Vec<u8> = name.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        entry.resize(64, 0);
        entry.extend((2 * name.len() as u16 + 2).to_le_bytes());
        entry.extend([kind, 1]);
        entry.extend(links.map(u32::to_le_bytes).concat());
        entry.extend([
            0x84, 0x10, 0x0c, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46,
        ]);
        entry.resize(116, 0);
        entry.extend(first.to_le_bytes());
        entry.extend((size as u64).to_le_bytes());
        directory.extend(entry);
    };
    entry(&[b'R'.into()], 5, [u32::MAX, u32::MAX, 1], END, 0);
    for (index, (name, content)) in streams.iter().enumerate() {
        let after = index as u32 + 2;
        let after = if index + 1 < streams.len() {
            after
        } else {
            u32::MAX
        };
        entry(
            name,
            2,
            [u32::MAX, after, u32::MAX],
            add(content),
            content.len(),
        );
    }
    let directory = add(&directory);
    let tables = next.len() as u32;
    let count = next.len() / 127 + 1;
    next.resize(next.len() + count, 0xffff_fffd);
    next.resize(count * 128, u32::MAX);
    data.extend(next.iter().flat_map(|next| next.to_le_bytes()));

    let mut file = vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
    file.resize(24, 0);
    file.extend([0x3e, 0, 3, 0, 0xfe, 0xff, 9, 0, 6, 0]);
    file.resize(44, 0);
    // There is no mini stream.
    let numbers = [count as u32, directory, 0, 0, END, 0, END, 0];
    file.extend(numbers.map(u32::to_le_bytes).concat());
    assert!(count <= 109);
    file.extend((tables..tables + count as u32).flat_map(u32::to_le_bytes));
    file.resize(SECTOR, 0xff);
    file.extend(data);
    file
}

fn with_limits(data: Vec<u8>, limits: Limits) -> Result<Archive> {
    let ctx = Ctx::builder().limits(limits).build();
    let input = Input::from_source(Arc::new(data), "x.msi");
    engine().open_input(input, &OpenOptions::default(), &ctx)
}

/// A package with `names` for media, of which each has a cabinet of three files.
fn package_with_media(names: &[String], cabinets: usize) -> Vec<u8> {
    let mut package = Builder::default();
    let rows = names.iter().enumerate().map(|(index, name)| {
        let name = package.string(name.as_bytes());
        vec![index as u16 + 0x8001, name]
    });
    let rows: Vec<_> = rows.collect();
    package.table("Media", &["LastSequence", "Cabinet"], &rows);
    let row = ["data", "", "data.bin"].map(|text| package.string(text.as_bytes()));
    let row = [&row[..], &[0x8001]].concat();
    let columns = ["File", "Component_", "FileName", "Sequence"];
    package.table("File", &columns, &[row]);
    for name in &names[..cabinets] {
        let name = name[1..].encode_utf16().collect();
        package.streams.push((name, fixture("msi/small.cab")));
    }
    package.finish()
}

#[test]
fn many_cabinets() {
    let limits = Limits {
        max_entries: Some(50),
        ..Limits::default()
    };
    // The files of all cabinets count together.
    let names: Vec<String> = (0..30).map(|number| format!("#cab{number}")).collect();
    let package = package_with_media(&names, 30);
    with_limits(package.clone(), Limits::default()).unwrap();
    let error = with_limits(package, limits).err().unwrap();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);

    // The same one under many names counts only once.
    let name = |number: usize| {
        let letters = "abcdefgh".bytes().enumerate();
        let letters = letters.map(|(bit, letter)| letter - (32 * (number >> bit & 1)) as u8);
        format!("#{}", String::from_utf8(letters.collect()).unwrap())
    };
    let names: Vec<String> = (0..200).map(name).collect();
    assert!(with_limits(package_with_media(&names, 1), limits).is_ok());
}

/// Strings are stored once, but paths are not.
#[test]
fn long_names_for_many_files() {
    let limits = Limits {
        max_decoder_memory: Some(10 << 20),
        ..Limits::default()
    };
    let mut package = Builder::default();
    let name = package.string(&vec![b'x'; 1 << 20]);
    let rows: Vec<_> = (0..100).map(|n| vec![0, 0, name, 0x8001 + n]).collect();
    let columns = ["File", "Component_", "FileName", "Sequence"];
    package.table("File", &columns, &rows);
    let error = with_limits(package.finish(), limits).err().unwrap();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);

    let mut package = Builder::default();
    let names: Vec<_> = (0..200)
        .map(|n| package.string(format!("d{n}").as_bytes()))
        .collect();
    let long = package.string(&vec![b'x'; 1 << 20]);
    let folders: Vec<_> = names.windows(2).map(|w| vec![w[1], w[0], long]).collect();
    let columns = ["Directory", "Directory_Parent", "DefaultDir"];
    package.table("Directory", &columns, &folders);
    let (component, file) = (package.string(b"c"), package.string(b"file"));
    package.table(
        "Component",
        &["Component", "Directory_"],
        &[vec![component, names[199]]],
    );
    let columns = ["File", "Component_", "FileName", "Sequence"];
    package.table("File", &columns, &[vec![file, component, file, 0x8001]]);
    let archive = with_limits(package.finish(), limits).unwrap();
    assert!(archive.entries()[0].path.len() < 1 << 20);
}

#[test]
fn hostile_input() {
    mutate(&engine(), &unpacked("inside.msi"), "x.msi", 300);
    mutate(&engine(), &unpacked("streams.cfb"), "x.doc", 300);
}
