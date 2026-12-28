//! Writing the stream of records, divided into volumes.
//!
//! The stream is cut wherever a volume is full, even in the middle of a header.
//! There is one exception: `unalz` gets lost if a member or the data of a member
//! begins exactly at the beginning of a volume. Where that would happen, the
//! header gets wider size fields. If that does not help, one or two bytes move
//! to the next volume, which makes this one shorter than the others.

use std::{
    io::{Seek, SeekFrom, Write},
    path::PathBuf,
};

use babydeer_core::{Error, Result, output::Output};

use crate::layout::{TRAILER_LEN, VOLUME_HEADER_LEN, trailer, volume_header};

/// ALZip can handle this many, according to its makers. There is a name for one
/// more.
const MAX_VOLUMES: usize = 2600;

/// What each volume holds in addition to its share of the stream.
const OVERHEAD: u64 = VOLUME_HEADER_LEN + TRAILER_LEN;

/// More bytes than this are never moved: only the two edges of a member with a
/// single byte of data are next to each other.
const MAX_MOVED: usize = 2;

/// Writes the joined payloads of all volumes.
#[derive(Debug)]
pub struct Cutter {
    output: Output,
    /// Position in the stream at which each volume begins.
    starts: Vec<u64>,
    position: u64,
    /// Where the current volume is full, if the archive is split. The program in
    /// front of a self-extracting archive makes the first one smaller.
    full: Option<u64>,
    /// The last bytes written, the latest one at the end.
    latest: [u8; MAX_MOVED],
    /// The latest positions at which no volume may begin.
    edges: [Option<u64>; 2],
}

impl Cutter {
    pub fn new(mut output: Output) -> Result<Self> {
        output.set_auto_split(false);
        let mut cutter = Cutter {
            output,
            starts: Vec::new(),
            position: 0,
            full: None,
            latest: [0; MAX_MOVED],
            edges: [None; 2],
        };
        cutter.begin_volume(0)?;
        Ok(cutter)
    }

    /// Position in the stream.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Start a volume with the last bytes of the one before.
    fn begin_volume(&mut self, moved: usize) -> Result<()> {
        self.output
            .write_all(&volume_header(self.starts.len() as u32))?;
        let start = self.position - moved as u64;
        self.starts.push(start);
        let room = self.output.volume_remaining();
        self.full = room.map(|room| start + room.saturating_sub(TRAILER_LEN));
        self.output.write_all(&self.latest[MAX_MOVED - moved..])?;
        Ok(())
    }

    fn next_volume(&mut self, moved: usize) -> Result<()> {
        if self.starts.len() >= MAX_VOLUMES {
            return Err(Error::limit(format!(
                "an ALZ archive cannot have more than {MAX_VOLUMES} volumes; choose a larger size"
            )));
        }
        if moved > 0 {
            self.output.seek(SeekFrom::Current(-(moved as i64)))?;
        }
        self.output.write_all(&trailer(false))?;
        self.output.next_volume()?;
        self.begin_volume(moved)
    }

    pub fn write(&mut self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            if self.full == Some(self.position) {
                self.next_volume(0)?;
            }
            let room = self.full.map_or(u64::MAX, |full| full - self.position);
            let len = usize::try_from(room).unwrap_or(usize::MAX).min(data.len());
            let (now, later) = data.split_at(len);
            self.output.write_all(now)?;
            self.position += len as u64;
            for &byte in &now[len.saturating_sub(MAX_MOVED)..] {
                self.latest = [self.latest[1], byte];
            }
            data = later;
        }
        Ok(())
    }

    /// No volume may begin here. More has to follow.
    pub fn edge(&mut self) -> Result<()> {
        self.edges = [self.edges[1], Some(self.position)];
        if self.full == Some(self.position) {
            let is_edge = |moved: usize| self.edges.contains(&Some(self.position - moved as u64));
            let moved = if is_edge(1) { 2 } else { 1 };
            self.next_volume(moved)?;
        }
        Ok(())
    }

    /// The narrowest size fields, but at least `width`, with which neither the
    /// beginning nor the end of the data of a member coincides with that of a
    /// volume. `head` is the size of everything in front of the data with size
    /// fields of zero width; `packed` may be unknown.
    pub fn width(&self, width: u8, head: u64, packed: Option<u64>) -> u8 {
        let Some(full) = self.full else {
            return width;
        };
        let others = self.output.volume_size().unwrap_or(0);
        let others = others.saturating_sub(OVERHEAD).max(1);
        let is_free = |at: u64| at < full || !(at - full).is_multiple_of(others);
        std::iter::successors(Some(width), |width| Some(width * 2))
            .take_while(|&width| width <= 8)
            .find(|&width| {
                let start = self.position + head + 2 * u64::from(width);
                is_free(start) && packed.is_none_or(|len| is_free(start + len))
            })
            .unwrap_or(width)
    }

    /// Replace bytes that were written before.
    pub fn patch(&mut self, mut position: u64, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let next = self.starts.partition_point(|&start| start <= position);
            let room = match self.starts.get(next) {
                Some(end) => end - position,
                None => u64::MAX,
            };
            let len = usize::try_from(room).unwrap_or(usize::MAX).min(data.len());
            let (now, later) = data.split_at(len);
            let before = VOLUME_HEADER_LEN + (next as u64 - 1) * OVERHEAD;
            self.output.seek(SeekFrom::Start(position + before))?;
            self.output.write_all(now)?;
            position += len as u64;
            data = later;
        }
        self.output.seek(SeekFrom::End(0))?;
        Ok(())
    }

    /// Write the end record. Returns the files and their total size.
    pub fn finish(mut self) -> Result<(Vec<PathBuf>, u64)> {
        self.output.write_all(&trailer(true))?;
        let size = self.output.len();
        Ok((self.output.commit()?, size))
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use babydeer_core::testing::Rng;

    use super::*;
    use crate::volumes::volume_path;

    const VOLUME_SIZE: u64 = 64 << 10;
    const CAPACITY: u64 = VOLUME_SIZE - OVERHEAD;

    fn cutter(dir: &Path, split: bool) -> Cutter {
        let naming = Arc::new(|path: &Path, index, _count| volume_path(path, index));
        let size = split.then_some(VOLUME_SIZE);
        Cutter::new(Output::create(dir.join("x.alz"), size, false, naming).unwrap()).unwrap()
    }

    /// The payloads of the files, without the end record.
    fn payloads(files: &[PathBuf]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for (index, file) in files.iter().enumerate() {
            let data = std::fs::read(file).unwrap();
            assert!(data.len() as u64 <= VOLUME_SIZE);
            let payload = data.strip_prefix(&volume_header(index as u32)).unwrap();
            let last = index + 1 == files.len();
            out.push(payload.strip_suffix(&trailer(last)).unwrap().to_vec());
        }
        out
    }

    #[test]
    fn volumes_are_filled_completely() {
        let dir = tempfile::tempdir().unwrap();
        let data = Rng(1).bytes(200_000);
        let mut cutter = cutter(dir.path(), true);
        for part in data.chunks(777) {
            cutter.write(part).unwrap();
        }
        let (files, size) = cutter.finish().unwrap();
        let parts = payloads(&files);
        assert_eq!(size, 200_000 + OVERHEAD * 4);
        assert_eq!(parts.len(), 4);
        assert!(parts[..3].iter().all(|p| p.len() as u64 == CAPACITY));
        assert!(parts.concat() == data);
    }

    #[test]
    fn volumes_never_begin_at_an_edge() {
        let data = Rng(2).bytes(200_000);
        // Edges at the end of the first volume and right before it.
        for edges in [&[0][..], &[1], &[0, 1], &[0, 40]] {
            let dir = tempfile::tempdir().unwrap();
            let mut cutter = cutter(dir.path(), true);
            let mut edges: Vec<u64> = edges.iter().map(|before| CAPACITY - before).collect();
            edges.sort_unstable();
            let mut at = 0;
            for &edge in &edges {
                cutter.write(&data[at..edge as usize]).unwrap();
                cutter.edge().unwrap();
                at = edge as usize;
            }
            cutter.write(&data[at..]).unwrap();
            let (files, _) = cutter.finish().unwrap();
            let parts = payloads(&files);
            assert!(parts.concat() == data);
            let first = parts[0].len() as u64;
            assert!(!edges.contains(&first), "{edges:?}");
            assert!(first + 2 >= CAPACITY);
        }
    }

    #[test]
    fn a_volume_that_is_just_full_needs_no_further_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut cutter = cutter(dir.path(), true);
        cutter.write(&Rng(3).bytes(CAPACITY as usize)).unwrap();
        assert_eq!(cutter.finish().unwrap().0.len(), 1);
    }

    #[test]
    fn wider_fields_avoid_edges() {
        let dir = tempfile::tempdir().unwrap();
        let mut cutter = cutter(dir.path(), true);
        cutter.write(&Rng(4).bytes(CAPACITY as usize - 50)).unwrap();
        // With 2 bytes per size, the data would begin or end at the boundary.
        assert_eq!(cutter.width(2, 46, Some(10)), 4);
        assert_eq!(cutter.width(2, 26, Some(20)), 4);
        assert_eq!(cutter.width(2, 46, None), 4);
        assert_eq!(cutter.width(2, 26, Some(20 + 3 * CAPACITY)), 4);
        // Four bytes do not help either.
        assert_eq!(cutter.width(2, 46, Some(CAPACITY - 4)), 8);
        assert_eq!(cutter.width(2, 30, Some(5)), 2);
        assert_eq!(cutter.width(8, 34, Some(5)), 8);
    }

    #[test]
    fn patches_may_cross_a_boundary() {
        for split in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut data = Rng(5).bytes(150_000);
            let mut cutter = cutter(dir.path(), split);
            cutter.write(&data[..CAPACITY as usize]).unwrap();
            cutter.edge().unwrap();
            cutter.write(&data[CAPACITY as usize..]).unwrap();
            for at in [0, CAPACITY as usize - 10, 2 * CAPACITY as usize - 3] {
                cutter.patch(at as u64, &[0xaa; 20]).unwrap();
                data[at..at + 20].fill(0xaa);
            }
            cutter.write(b"more").unwrap();
            data.extend(b"more");
            let (files, _) = cutter.finish().unwrap();
            if split {
                assert!(payloads(&files).concat() == data);
            } else {
                let file = std::fs::read(&files[0]).unwrap();
                assert!(file[8..file.len() - 16] == data);
            }
        }
    }
}
