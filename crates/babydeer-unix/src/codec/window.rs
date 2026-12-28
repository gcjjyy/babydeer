//! A buffer for formats that have to look ahead.

use std::io::{self, Read};

/// A reader whose next bytes can be looked at before they are taken.
pub(crate) struct Window<R> {
    source: R,
    /// What was read and not taken yet is in `start..end`.
    data: Vec<u8>,
    start: usize,
    end: usize,
    is_at_end: bool,
    taken: u64,
}

/// How much is read at once.
const PORTION: usize = 128 << 10;

impl<R: Read> Window<R> {
    pub fn new(source: R) -> Self {
        Window {
            source,
            data: Vec::new(),
            start: 0,
            end: 0,
            is_at_end: false,
            taken: 0,
        }
    }

    /// How many bytes have been taken so far.
    pub fn taken(&self) -> u64 {
        self.taken
    }

    /// What is there without reading any further.
    pub fn buffered(&self) -> &[u8] {
        &self.data[self.start..self.end]
    }

    /// The next bytes: at least `len`, or everything that is left.
    pub fn peek(&mut self, len: usize) -> io::Result<&[u8]> {
        if self.end - self.start < len && !self.is_at_end {
            self.fill(len)?;
        }
        Ok(self.buffered())
    }

    /// The next bytes, or none at the end.
    pub fn more(&mut self) -> io::Result<&[u8]> {
        self.peek(1)
    }

    /// Leave out the next `len` bytes, which have been looked at.
    pub fn consume(&mut self, len: usize) {
        let len = len.min(self.end - self.start);
        self.start += len;
        self.taken += len as u64;
    }

    /// Give back bytes that were read but not used.
    pub fn restore(&mut self, bytes: &[u8]) {
        if let Some(start) = self.start.checked_sub(bytes.len()) {
            self.data[start..self.start].copy_from_slice(bytes);
            self.start = start;
        } else {
            let rest = self.data.drain(..self.end).skip(self.start);
            let data: Vec<u8> = bytes.iter().copied().chain(rest).collect();
            (self.start, self.end) = (0, data.len());
            self.data = data;
        }
        self.taken -= bytes.len() as u64;
    }

    fn fill(&mut self, len: usize) -> io::Result<()> {
        self.data.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        let size = len.next_multiple_of(PORTION);
        if self.data.len() < size {
            self.data.resize(size, 0);
        }
        while self.end < len && !self.is_at_end {
            match self.source.read(&mut self.data[self.end..]) {
                Ok(0) => self.is_at_end = true,
                Ok(n) => self.end += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Search for the next place where `is_match` accepts what follows, and leave out
    /// everything before. It is shown at least `len` bytes, except at the end. Returns
    /// whether there is such a place.
    pub fn search(&mut self, len: usize, is_match: impl Fn(&[u8]) -> bool) -> io::Result<bool> {
        loop {
            let data = self.peek(PORTION.max(len))?;
            let is_last = data.len() < PORTION.max(len);
            let places = if is_last {
                data.len()
            } else {
                data.len() - len + 1
            };
            let found = (0..places).find(|at| is_match(&data[*at..]));
            self.consume(found.unwrap_or(places));
            if found.is_some() || is_last {
                return Ok(found.is_some());
            }
        }
    }
}

impl<R: Read> Read for Window<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let data = self.more()?;
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        self.consume(n);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Yields a single byte at a time.
    struct Slow<'a>(&'a [u8]);

    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn looking_ahead_takes_nothing() {
        let mut window = Window::new(Slow(b"0123456789"));
        assert!(window.peek(4).unwrap().starts_with(b"0123"));
        window.consume(3);
        assert!(window.peek(2).unwrap().starts_with(b"34"));
        assert_eq!(window.peek(100).unwrap(), b"3456789");
        let mut rest = Vec::new();
        window.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"3456789");
        assert!(window.more().unwrap().is_empty());
    }

    #[test]
    fn what_was_not_used_can_be_given_back() {
        let mut window = Window::new(&b"0123456789"[..]);
        let mut buf = [0; 6];
        window.read_exact(&mut buf).unwrap();
        window.restore(&buf[4..]);
        assert_eq!(
            (window.taken(), window.peek(3).unwrap()),
            (4, &b"456789"[..])
        );
        // The buffer has moved in the meantime.
        window.consume(4);
        let mut window = Window::new(Slow(b"0123456789"));
        window.read_exact(&mut buf).unwrap();
        window.peek(2).unwrap();
        window.restore(&buf[1..]);
        assert_eq!(window.taken(), 1);
        assert_eq!(window.peek(100).unwrap(), b"123456789");
    }

    #[test]
    fn searching_finds_places_across_portions() {
        for at in [0, 5, PORTION - 2, PORTION, 3 * PORTION + 1] {
            let mut data = vec![b'.'; at];
            data.extend(b"magic!");
            let mut window = Window::new(&data[..]);
            assert!(window.search(5, |d| d.starts_with(b"magic")).unwrap());
            assert_eq!(window.peek(100).unwrap(), b"magic!");
            window.consume(1);
            assert!(!window.search(5, |d| d.starts_with(b"magic")).unwrap());
            assert!(window.more().unwrap().is_empty());
        }
    }
}
