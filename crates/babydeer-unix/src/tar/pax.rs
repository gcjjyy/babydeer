//! Records with properties of an entry, or of all that follow.
//!
//! ```text
//! 30 mtime=1700000000.123456789\n
//! ```
//!
//! Each begins with its own length in decimal digits, which includes these digits, the
//! space and the line feed. Text is in UTF-8, although GNU tar just writes whatever bytes
//! a name consists of.

use std::collections::HashMap;

use babydeer_core::{Error, Result, time::Timestamp};

/// Records in the order of the archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Records(Vec<(Vec<u8>, Vec<u8>)>);

impl Records {
    /// Add the records of an entry of the type `x` or `g`. Those in front of the first
    /// damaged one are added in any case.
    pub fn read(&mut self, mut data: &[u8]) -> Result<()> {
        // Some programs count the zeros behind the records as well.
        while data.first().is_some_and(|byte| *byte != 0) {
            let record;
            (record, data) =
                split(data).ok_or_else(|| Error::corrupt("an extended header is damaged"))?;
            self.0.push(record);
        }
        Ok(())
    }

    pub fn push(&mut self, key: &str, value: impl Into<Vec<u8>>) {
        self.0.push((key.into(), value.into()));
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.0.iter().map(|(key, value)| (&key[..], &value[..]))
    }

    /// The last value for a key.
    pub fn get(&self, key: &str) -> Option<&[u8]> {
        let mut found = self.0.iter().rev().filter(|(k, _)| k == key.as_bytes());
        found.next().map(|(_, value)| &value[..])
    }

    /// Remove the records that `is_wanted` does not accept.
    pub fn retain(&mut self, is_wanted: impl Fn(&[u8]) -> bool) {
        self.0.retain(|(key, _)| is_wanted(key));
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (key, value) in &self.0 {
            // Space, equals sign and line feed.
            let rest = key.len() + value.len() + 3;
            let mut len = rest + 1;
            while len != rest + len.to_string().len() {
                len = rest + len.to_string().len();
            }
            out.extend(format!("{len} ").into_bytes());
            out.extend(key);
            out.push(b'=');
            out.extend(value);
            out.push(b'\n');
        }
        out
    }
}

/// Records for all following entries. There can be any number of headers with some of them,
/// so it must not matter how many there are already.
#[derive(Debug, Clone, Default)]
pub(super) struct Globals {
    values: HashMap<Vec<u8>, Vec<u8>>,
    /// Length of all keys and values.
    len: usize,
}

impl Globals {
    /// Later records take the place of earlier ones.
    pub fn add(&mut self, records: Records) {
        for (key, value) in records.0 {
            let key_len = key.len();
            self.len += key_len + value.len();
            if let Some(old) = self.values.insert(key, value) {
                self.len -= key_len + old.len();
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&[u8]> {
        self.values.get(key.as_bytes()).map(Vec::as_slice)
    }

    pub fn len(&self) -> usize {
        self.len
    }
}

type Record = (Vec<u8>, Vec<u8>);

fn split(data: &[u8]) -> Option<(Record, &[u8])> {
    let digits = data.iter().take(20).position(|byte| *byte == b' ')?;
    let len = usize::try_from(decimal(&data[..digits])?).ok()?;
    let (record, rest) = data.split_at_checked(len)?;
    let (b'\n', text) = record.get(digits + 1..)?.split_last()? else {
        return None;
    };
    let middle = text.iter().position(|byte| *byte == b'=')?;
    let key = text[..middle].to_vec();
    (!key.is_empty()).then(|| ((key, text[middle + 1..].to_vec()), rest))
}

pub(super) fn decimal(digits: &[u8]) -> Option<u64> {
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0u64, |value, digit| {
        let digit = digit.checked_sub(b'0').filter(|digit| *digit < 10)?;
        value.checked_mul(10)?.checked_add(u64::from(digit))
    })
}

/// Read a time in seconds since 1970, with decimal places and maybe a sign.
pub(super) fn time(text: &[u8]) -> Option<Timestamp> {
    let (is_negative, text) = match text {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, text),
    };
    let mut parts = text.splitn(2, |byte| *byte == b'.');
    let seconds = i64::try_from(decimal(parts.next()?)?).ok()?;
    let mut nanos = 0;
    let fraction = parts.next().unwrap_or_default();
    for i in 0..9 {
        let digit = fraction.get(i).unwrap_or(&b'0');
        nanos = nanos * 10 + u32::from(digit.checked_sub(b'0').filter(|digit| *digit < 10)?);
    }
    match (is_negative, nanos) {
        (false, _) => babydeer_core::time::from_unix_nanos(seconds, nanos),
        (true, 0) => babydeer_core::time::from_unix(-seconds),
        (true, _) => babydeer_core::time::from_unix_nanos(-seconds - 1, 1_000_000_000 - nanos),
    }
}

/// Write a time so that [`time`] can read it.
pub(super) fn time_text(time: Timestamp) -> String {
    let (seconds, nanos) = babydeer_core::time::to_unix_nanos(time);
    match (seconds, nanos) {
        (_, 0) => seconds.to_string(),
        (0.., _) => format!("{seconds}.{nanos:09}")
            .trim_end_matches('0')
            .to_owned(),
        (..0, _) => format!("-{}.{:09}", -(seconds + 1), 1_000_000_000 - nanos)
            .trim_end_matches('0')
            .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_writing_and_reading() {
        let mut records = Records::default();
        // The length of the length changes with the length.
        for len in [1, 80, 87, 88, 89, 985, 986, 987, 100_000] {
            records.push("path", vec![b'x'; len]);
        }
        records.push("comment", "two\nlines = one record");
        let mut read = Records::default();
        read.read(&records.to_bytes()).unwrap();
        assert_eq!(read, records);
        assert_eq!(read.get("path").unwrap().len(), 100_000);
        let mut globals = Globals::default();
        globals.add(read.clone());
        globals.add(read);
        assert_eq!(globals.get("path").unwrap().len(), 100_000);
        assert_eq!(globals.len(), 4 + 100_000 + 7 + 22);
    }

    #[test]
    fn damaged_records_are_refused() {
        let good = b"12 path=abc\n";
        let mut records = Records::default();
        records.read(good).unwrap();
        records.read(b"12 path=abc\n\0\0\0").unwrap();
        for bad in [
            &b"13 path=abc\n"[..],
            b"11 path=abc\n",
            b"12 path-abc\n",
            b"12path=abcd\n",
            b"99999999999999999999 path=abc\n",
            b"3 \n",
            b"2 \n",
            b"0 ",
            b"7 =abc\n",
        ] {
            let mut records = Records::default();
            assert!(records.read(bad).is_err(), "{}", bad.escape_ascii());
            assert!(records.is_empty());
        }
    }

    #[test]
    fn times_have_fractions_and_signs() {
        for (text, nanos) in [
            ("0", 0),
            ("1700000000", 1_700_000_000_000_000_000),
            ("1700000000.5", 1_700_000_000_500_000_000),
            ("1700000000.000000001", 1_700_000_000_000_000_001),
            ("-5", -5_000_000_000),
            ("-5.25", -5_250_000_000),
            ("-0.25", -250_000_000),
        ] {
            let time = time(text.as_bytes()).unwrap();
            assert_eq!(time.as_nanosecond(), nanos, "{text}");
            assert_eq!(time_text(time), text);
        }
        assert!(time(b"1.0000000009").is_some());
        for bad in ["", "-", "1e9", "1.x", ".5", "99999999999999999999"] {
            assert_eq!(time(bad.as_bytes()), None, "{bad}");
        }
    }
}
