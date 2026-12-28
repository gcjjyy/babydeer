//! Conversions between the time representations found in archives.
//!
//! The engine works with absolute UTC instants ([`Timestamp`]). DOS-style
//! timestamps are wall-clock times without a zone; like every other archiver we
//! interpret them in the time zone of the computer we run on.

use std::time::SystemTime;

pub use jiff::Timestamp;
use jiff::{civil::DateTime, tz::TimeZone};

/// Seconds between 1601-01-01 (Windows FILETIME) and 1970-01-01.
const FILETIME_UNIX_DIFF: i64 = 11_644_473_600;

pub fn from_unix(seconds: i64) -> Option<Timestamp> {
    Timestamp::from_second(seconds).ok()
}

pub fn from_unix_nanos(seconds: i64, nanos: u32) -> Option<Timestamp> {
    if nanos >= 1_000_000_000 {
        return None;
    }
    // jiff wants both parts to have the same sign.
    if seconds < 0 && nanos > 0 {
        return Timestamp::new(seconds + 1, nanos as i32 - 1_000_000_000).ok();
    }
    Timestamp::new(seconds, nanos as i32).ok()
}

/// Split into floor seconds and a non-negative nanosecond part.
pub fn to_unix_nanos(ts: Timestamp) -> (i64, u32) {
    let (seconds, nanos) = (ts.as_second(), ts.subsec_nanosecond());
    if nanos < 0 {
        (seconds - 1, (nanos + 1_000_000_000) as u32)
    } else {
        (seconds, nanos as u32)
    }
}

/// Windows FILETIME: 100 ns ticks since 1601-01-01 UTC. Zero means "not set".
pub fn from_filetime(ticks: u64) -> Option<Timestamp> {
    if ticks == 0 {
        return None;
    }
    let seconds = i64::try_from(ticks / 10_000_000).ok()? - FILETIME_UNIX_DIFF;
    from_unix_nanos(seconds, (ticks % 10_000_000) as u32 * 100)
}

pub fn to_filetime(ts: Timestamp) -> u64 {
    let (seconds, nanos) = to_unix_nanos(ts);
    let Ok(seconds) = u64::try_from(seconds + FILETIME_UNIX_DIFF) else {
        return 0;
    };
    seconds * 10_000_000 + u64::from(nanos / 100)
}

/// MS-DOS date and time words, local wall-clock time with 2 s resolution.
/// Returns `None` for impossible dates such as the all-zero value.
pub fn from_dos(date: u16, time: u16) -> Option<Timestamp> {
    from_dos_in(date, time, &TimeZone::system())
}

pub fn from_dos_in(date: u16, time: u16, tz: &TimeZone) -> Option<Timestamp> {
    let datetime = DateTime::new(
        (date >> 9) as i16 + 1980,
        ((date >> 5) & 0x0f) as i8,
        (date & 0x1f) as i8,
        (time >> 11) as i8,
        ((time >> 5) & 0x3f) as i8,
        // 60 and 62 are representable but invalid; clamp like other tools do.
        ((time & 0x1f) * 2).min(59) as i8,
        0,
    )
    .ok()?;
    // Picks a sensible instant for times skipped or repeated by DST changes.
    tz.to_ambiguous_timestamp(datetime).compatible().ok()
}

/// The (date, time) words for a timestamp, clamped to the DOS range 1980-2107.
pub fn to_dos(ts: Timestamp) -> (u16, u16) {
    to_dos_in(ts, &TimeZone::system())
}

pub fn to_dos_in(ts: Timestamp, tz: &TimeZone) -> (u16, u16) {
    let dt = tz.to_datetime(ts);
    if dt.year() < 1980 {
        return (0x0021, 0);
    }
    if dt.year() > 2107 {
        return (0xff9f, 0xbf7d);
    }
    let date = (((dt.year() - 1980) as u16) << 9) | ((dt.month() as u16) << 5) | dt.day() as u16;
    let time = ((dt.hour() as u16) << 11) | ((dt.minute() as u16) << 5) | (dt.second() as u16 / 2);
    (date, time)
}

/// Both DOS words packed as most formats store them (date in the high half).
pub fn from_dos_u32(value: u32) -> Option<Timestamp> {
    from_dos((value >> 16) as u16, value as u16)
}

pub fn to_dos_u32(ts: Timestamp) -> u32 {
    let (date, time) = to_dos(ts);
    u32::from(date) << 16 | u32::from(time)
}

pub fn from_system_time(time: SystemTime) -> Option<Timestamp> {
    Timestamp::try_from(time).ok()
}

/// `None` if the platform cannot represent the instant.
pub fn to_system_time(ts: Timestamp) -> Option<SystemTime> {
    SystemTime::try_from(ts).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn dos_times_are_local() {
        let seoul = TimeZone::get("Asia/Seoul").unwrap();
        // 2024-05-17 13:45:58 KST
        let (date, time) = (0x58b1, 0x6dbd);
        let ts = from_dos_in(date, time, &seoul).unwrap();
        assert_eq!(ts, utc("2024-05-17T04:45:58Z"));
        assert_eq!(to_dos_in(ts, &seoul), (date, time));
    }

    #[test]
    fn dos_times_inside_a_dst_gap_still_resolve() {
        let ny = TimeZone::get("America/New_York").unwrap();
        // 2024-03-10 02:30 never happened in New York.
        let date = (44 << 9) | (3 << 5) | 10;
        let time = (2 << 11) | (30 << 5);
        assert_eq!(
            from_dos_in(date, time, &ny).unwrap(),
            utc("2024-03-10T07:30:00Z")
        );
    }

    #[test]
    fn impossible_dos_dates_are_rejected() {
        assert_eq!(from_dos_in(0, 0, &TimeZone::UTC), None);
        assert_eq!(from_dos_in(0xffff, 0xffff, &TimeZone::UTC), None);
    }

    #[test]
    fn dos_range_is_clamped() {
        assert_eq!(
            to_dos_in(utc("1975-01-01T00:00:00Z"), &TimeZone::UTC),
            (0x0021, 0)
        );
        let (date, _) = to_dos_in(utc("2200-01-01T00:00:00Z"), &TimeZone::UTC);
        assert_eq!(date >> 9, 127);
        assert!(from_dos_in(date, 0xbf7d, &TimeZone::UTC).is_some());
    }

    #[test]
    fn filetime_round_trip() {
        let ts = utc("2024-05-17T04:45:58.1234567Z");
        assert_eq!(from_filetime(to_filetime(ts)), Some(ts));
        assert_eq!(from_filetime(0), None);
        assert_eq!(
            from_filetime(116_444_736_000_000_000),
            Some(Timestamp::UNIX_EPOCH)
        );
        // Must not overflow on garbage.
        let _ = from_filetime(u64::MAX);
    }

    #[test]
    fn negative_unix_times_keep_their_fraction() {
        let ts = from_unix_nanos(-2, 500_000_000).unwrap();
        assert_eq!(ts, utc("1969-12-31T23:59:58.5Z"));
        assert_eq!(to_unix_nanos(ts), (-2, 500_000_000));
        assert_eq!(from_unix_nanos(0, 1_000_000_000), None);
    }
}
