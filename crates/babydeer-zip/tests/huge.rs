//! Archives beyond 4 GiB, of which only the interesting parts exist.

use std::{
    io::{self, Read},
    sync::Arc,
};

use babydeer_core::{
    Archive, Ctx, Engine, Entry,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
    source::Source,
};

const GIB: u64 = 1 << 30;

/// Zeros with something in between.
struct Sparse {
    size: u64,
    parts: Vec<(u64, Vec<u8>)>,
}

impl Sparse {
    fn put(&mut self, data: Vec<u8>) {
        let at = self.size;
        self.size += data.len() as u64;
        self.parts.push((at, data));
    }
}

impl Source for Sparse {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.size.saturating_sub(offset).min(buf.len() as u64) as usize;
        for (place, byte) in (offset..).zip(&mut buf[..len]) {
            let part = self.parts.partition_point(|(start, _)| *start <= place);
            let found = part.checked_sub(1).and_then(|part| {
                let (start, data) = &self.parts[part];
                data.get(usize::try_from(place - start).ok()?)
            });
            *byte = found.copied().unwrap_or(0);
        }
        Ok(len)
    }
}

/// Little-endian numbers with their lengths in bytes.
fn numbers(values: &[(u64, usize)]) -> Vec<u8> {
    let bytes = |&(value, len): &(u64, usize)| value.to_le_bytes().into_iter().take(len);
    values.iter().flat_map(bytes).collect()
}

/// Local header and central header of a stored file whose sizes are in a ZIP64 field, or
/// just cut off as the Finder of macOS does it.
fn headers(name: &str, size: u64, crc: u32, offset: u64, zip64: bool) -> (Vec<u8>, Vec<u8>) {
    let flags = if zip64 { 0 } else { 8 };
    let start = numbers(&[(20, 2), (flags, 2), (0, 2), (0, 2), (0x5000, 2)]);
    let len = name.len() as u64;
    let name = name.as_bytes();
    let all_ones = 0xffff_ffff;
    let sizes = |crc: u32, size: u64| {
        let size = if zip64 { all_ones } else { size };
        numbers(&[(crc.into(), 4), (size, 4), (size, 4), (len, 2)])
    };
    let in_front = if zip64 { sizes(crc, size) } else { sizes(0, 0) };
    let wide = numbers(&[(1, 2), (16, 2), (size, 8), (size, 8)]);
    let (wide, extra_len) = if zip64 { (wide, 20) } else { (Vec::new(), 0) };
    let local = [
        b"PK\x03\x04",
        &*start,
        &in_front,
        &numbers(&[(extra_len, 2)]),
        name,
        &wide,
    ];
    let made_by = if zip64 { 45 } else { 0x0315 };
    let wider = numbers(&[(1, 2), (24, 2), (size, 8), (size, 8), (offset, 8)]);
    let (wider, extra_len) = if zip64 { (wider, 28) } else { (Vec::new(), 0) };
    let mode = 0o100_644 << 16;
    let place = if zip64 { all_ones } else { offset };
    let central = [
        b"PK\x01\x02",
        &*numbers(&[(made_by, 2)]),
        &start,
        &sizes(crc, size),
        &numbers(&[
            (extra_len, 2),
            (0, 2),
            (0, 2),
            (0, 2),
            (mode, 4),
            (place, 4),
        ]),
        name,
        &wider,
    ];
    (local.concat(), central.concat())
}

/// A file of 5 GiB, one of 4 GiB and small ones before, between and behind them.
fn archive(zip64: bool) -> Archive {
    let mut source = Sparse {
        size: 0,
        parts: Vec::new(),
    };
    let mut list = Vec::new();
    for (name, size) in [
        ("a", 3),
        ("large", 5 * GIB),
        ("b", 3),
        ("exact", 4 * GIB),
        ("c", 3),
    ] {
        let content = if size == 3 { &b"xyz"[..] } else { &[] };
        let (local, central) = headers(name, size, crc32fast::hash(content), source.size, zip64);
        source.put(local);
        source.put(content.to_vec());
        source.size += size - content.len() as u64;
        list.extend(central);
        if !zip64 {
            source.put(b"PK\x07\x08".to_vec());
            source.put(numbers(&[
                (crc32fast::hash(content).into(), 4),
                (size, 4),
                (size, 4),
            ]));
        }
    }
    let start = source.size;
    let len = list.len() as u64;
    source.put(list);
    if zip64 {
        let record = source.size;
        source.put(b"PK\x06\x06".to_vec());
        let versions = [(44, 8), (45, 2), (45, 2)];
        source.put(numbers(&versions));
        source.put(numbers(&[(0, 8), (5, 8), (5, 8), (len, 8), (start, 8)]));
        source.put(b"PK\x06\x07".to_vec());
        source.put(numbers(&[(0, 4), (record, 8), (1, 4)]));
    }
    source.put(b"PK\x05\x06".to_vec());
    let offset = if zip64 { 0xffff_ffff } else { start };
    source.put(numbers(&[
        (0, 4),
        (5, 2),
        (5, 2),
        (len, 4),
        (offset, 4),
        (0, 2),
    ]));
    let input = Input::from_source(Arc::new(source), "huge.zip");
    let engine = Engine::new(babydeer_zip::handlers());
    engine
        .open_input(input, &OpenOptions::default(), &Ctx::default())
        .unwrap()
}

fn check(mut archive: Archive, sizes: [Option<u64>; 5]) {
    let found: Vec<_> = archive.entries().iter().map(|e| e.size).collect();
    assert_eq!(found, sizes);
    let small = Selection::Indices([0, 2, 4].into());
    let mut count = 0;
    let ctx = Ctx::default();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        data.read_to_end(&mut content)
            .unwrap_or_else(|e| panic!("{}: {e:?}", entry.path));
        assert_eq!(content, b"xyz");
        count += 1;
        Ok(Flow::Continue)
    };
    archive.read_entries(&small, &ctx, &mut sink).unwrap();
    assert_eq!((count, ctx.warnings()), (3, vec![]));
}

#[test]
fn sizes_and_offsets_with_64_bits() {
    let archive = archive(true);
    assert_eq!(archive.info().variant.as_deref(), Some("ZIP64"));
    assert_eq!(archive.info().sfx_offset, 0);
    let sizes = [3, 5 * GIB, 3, 4 * GIB, 3];
    check(archive, sizes.map(Some));
}

#[test]
fn archives_of_macos_without_zip64() {
    let archive = archive(false);
    assert_eq!(archive.info().sfx_offset, 0);
    // The packed sizes follow from the offsets, but the others are not known.
    let packed: Vec<_> = archive.entries().iter().map(|e| e.packed_size).collect();
    assert_eq!(packed, [3, 5 * GIB, 3, 4 * GIB, 3].map(Some));
    check(archive, [Some(3), None, Some(3), None, Some(3)]);
}
