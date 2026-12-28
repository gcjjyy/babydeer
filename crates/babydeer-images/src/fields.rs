//! Numbers and times at fixed places in the records of a file system.

use babydeer_core::time::Timestamp;
use jiff::{civil::DateTime, tz::TimeZone};

/// Reads numbers out of a record.
///
/// What lies behind the end of the record reads as zero, so that a record that was cut
/// off cannot do any harm. Whoever cares about the difference checks the length.
pub(crate) trait Fields {
    /// The `len` bytes at `at`, or fewer where the record ends.
    fn part(&self, at: usize, len: usize) -> &[u8];

    fn array<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut array = [0; N];
        let found = self.part(at, N);
        array[..found.len()].copy_from_slice(found);
        array
    }

    fn byte(&self, at: usize) -> u8 {
        self.array::<1>(at)[0]
    }

    fn u16_le(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.array(at))
    }

    fn u32_le(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.array(at))
    }

    fn u64_le(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.array(at))
    }

    fn u16_be(&self, at: usize) -> u16 {
        u16::from_be_bytes(self.array(at))
    }

    fn u32_be(&self, at: usize) -> u32 {
        u32::from_be_bytes(self.array(at))
    }

    fn u64_be(&self, at: usize) -> u64 {
        u64::from_be_bytes(self.array(at))
    }
}

impl Fields for [u8] {
    fn part(&self, at: usize, len: usize) -> &[u8] {
        let rest = self.get(at..).unwrap_or_default();
        &rest[..len.min(rest.len())]
    }
}

/// Text without the spaces and zeros that fill up its field.
pub(crate) fn trimmed(text: &[u8]) -> &[u8] {
    let len = text.iter().rposition(|&b| b != b' ' && b != 0);
    &text[..len.map_or(0, |last| last + 1)]
}

/// UTF-16 with the more significant byte first, up to the first zero.
pub(crate) fn utf16_be(text: &[u8]) -> String {
    let units = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_be_bytes(pair));
    let units: Vec<u16> = units.take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&units)
}

/// A time as people write it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Civil {
    pub year: i64,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub nanosecond: u32,
    /// How far the clock is ahead of UTC. Without it, the clock is that of the
    /// computer we run on.
    pub minutes_east: Option<i32>,
}

impl Civil {
    /// `None` for times that do not exist.
    pub fn timestamp(self) -> Option<Timestamp> {
        let small = |n: u8| i8::try_from(n).ok();
        let time = DateTime::new(
            i16::try_from(self.year).ok()?,
            small(self.month)?,
            small(self.day)?,
            small(self.hour)?,
            small(self.minute)?,
            // Leap seconds do not exist for computers.
            small(self.second)?.min(59),
            i32::try_from(self.nanosecond).ok()?,
        )
        .ok()?;
        let zone = match self.minutes_east {
            Some(minutes) => {
                let seconds = minutes.checked_mul(60)?;
                TimeZone::fixed(jiff::tz::Offset::from_seconds(seconds).ok()?)
            }
            None => TimeZone::system(),
        };
        zone.to_timestamp(time).ok()
    }
}
