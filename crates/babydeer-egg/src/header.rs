//! What is written about an entry in front of its content.

use babydeer_core::{
    Ctx, Error, Metadata, Result,
    time::{self, Timestamp},
};
use jiff::tz::TimeZone;

use crate::{
    reader::{RawFile, TYPE_DIRECTORY, TYPE_FILE, from_unix, from_windows},
    record::{DATA_MAX, attribute},
    scan::{PosixInfo, WindowsInfo},
};

const TICKS_PER_SECOND: u64 = 10_000_000;
/// Seconds from 1601, where Windows begins to count, to 1970.
const UNIX_EPOCH: u64 = 11_644_473_600;

/// Everything about an entry except its content.
#[derive(Debug)]
pub struct Header {
    pub path: String,
    pub comment: Option<Vec<u8>>,
    pub windows: Option<WindowsInfo>,
    pub posix: Option<PosixInfo>,
}

impl Header {
    pub fn new(
        path: String,
        meta: &Metadata,
        zone: &TimeZone,
        posix: bool,
        ctx: &Ctx,
    ) -> Result<Self> {
        let path = if path.contains('\\') {
            // ALZip would take it for the end of the name of a folder.
            let changed = path.replace('\\', "_");
            let message = "a backslash in the name became an underscore";
            ctx.warn("name_changed", message, Some(&path));
            changed
        } else {
            path
        };
        if path.len() > DATA_MAX {
            return Err(Error::invalid_argument(
                "the path is too long for an EGG archive",
            ));
        }
        let comment = meta.comment.as_deref().filter(|c| !c.is_empty());
        let comment = comment.map(line_ends).filter(|c| {
            let fits = c.len() <= DATA_MAX;
            if !fits {
                ctx.warn("comment_dropped", "the comment is too long", Some(&path));
            }
            fits
        });

        let ticks = meta.modified.map(|t| wall_clock(t, zone));
        if ticks.is_some_and(|t| t.is_none()) {
            ctx.warn("time_changed", "the time cannot be stored", Some(&path));
        }
        let ticks = ticks.flatten().unwrap_or(0);
        let folder = meta.kind.is_dir();
        let mut attributes = attribute::from_windows(match (meta.dos_attributes, meta.unix_mode) {
            (Some(attributes), _) => attributes,
            (None, Some(mode)) if mode & 0o200 == 0 => attribute::to_windows(attribute::READ_ONLY),
            _ => 0,
        });
        attributes &= !attribute::DIRECTORY;
        if folder {
            attributes |= attribute::DIRECTORY;
        }
        let kind = if folder { TYPE_DIRECTORY } else { TYPE_FILE };
        let posix = meta.unix_mode.filter(|_| posix).map(|mode| PosixInfo {
            mode: kind | mode & 0o7777,
            uid: meta.uid.unwrap_or(0),
            gid: meta.gid.unwrap_or(0),
            time: (ticks / TICKS_PER_SECOND).saturating_sub(UNIX_EPOCH),
        });
        Ok(Header {
            path,
            comment,
            windows: Some(WindowsInfo {
                time: ticks,
                attributes,
            }),
            posix,
        })
    }

    /// Keep what the original of an entry says and [`Metadata`] has no field for.
    pub fn restore(&mut self, raw: &RawFile, meta: &Metadata, zone: &TimeZone) {
        let member = raw.member();
        if let (Some(old), Some(new)) = (member.windows, &mut self.windows) {
            if from_windows(old.time, zone) == meta.modified {
                new.time = old.time;
            }
            if Some(attribute::to_windows(old.attributes)) == meta.dos_attributes {
                new.attributes |= old.attributes;
            }
        }
        if let Some(old) = member.posix {
            let seconds = |w: WindowsInfo| (w.time / TICKS_PER_SECOND).saturating_sub(UNIX_EPOCH);
            let time = if from_unix(old.time, zone) == meta.modified {
                old.time
            } else {
                self.windows.map_or(0, seconds)
            };
            self.posix = Some(PosixInfo {
                mode: meta
                    .unix_mode
                    .map_or(old.mode, |m| old.mode & !0o7777 | m & 0o7777),
                uid: meta.uid.unwrap_or(old.uid),
                gid: meta.gid.unwrap_or(old.gid),
                time,
            });
            if member.windows.is_none() {
                self.windows = None;
            }
        }
    }
}

/// Windows shows the lines of a comment as one if there is no carriage return.
pub fn line_ends(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .into_bytes()
}

/// ALZip stores what the clock on the wall shows, in whole seconds, as if it were
/// UTC. `None` if Windows has no number for that time.
fn wall_clock(time: Timestamp, zone: &TimeZone) -> Option<u64> {
    let shown = TimeZone::UTC.to_timestamp(zone.to_datetime(time)).ok()?;
    let ticks = time::to_filetime(shown);
    Some(ticks - ticks % TICKS_PER_SECOND).filter(|&t| t > 0)
}
