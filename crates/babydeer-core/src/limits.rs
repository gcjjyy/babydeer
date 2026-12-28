//! Upper bounds that keep hostile archives from using up the computer.

use std::sync::{
    LazyLock,
    atomic::{AtomicU64, Ordering},
};

use crate::error::{Error, Result};

/// What one operation may use and produce at most.
///
/// The defaults suit a person who sees the list of files and the free space and
/// can cancel. Programs that unpack whatever they are given should set
/// `max_total_bytes` and `ratio_of_announced` as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Total unpacked bytes one operation may produce.
    pub max_total_bytes: Option<u64>,
    /// Number of entries in an archive.
    pub max_entries: Option<u64>,
    /// Unpacked/packed ratio, only enforced beyond `ratio_floor_bytes` and for
    /// output that the entries have not announced in their sizes.
    pub max_ratio: Option<u64>,
    pub ratio_floor_bytes: u64,
    /// Enforce the ratio for announced output, too. It would hit disk images full
    /// of zeros, which are perfectly honest about their size.
    pub ratio_of_announced: bool,
    /// Memory that all decoders of an operation may have together, for example for
    /// their dictionaries. Archives declare what they need, so a tiny file could
    /// otherwise exhaust the computer. By default a quarter of the installed memory,
    /// at least 256 MiB and at most 4 GiB.
    pub max_decoder_memory: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_total_bytes: None,
            // An entry takes about half a kilobyte of memory.
            max_entries: Some(2_000_000),
            max_ratio: Some(20_000),
            ratio_floor_bytes: 1 << 30,
            ratio_of_announced: false,
            max_decoder_memory: Some(*DECODER_MEMORY),
        }
    }
}

impl Limits {
    pub fn unlimited() -> Self {
        Limits {
            max_total_bytes: None,
            max_entries: None,
            max_ratio: None,
            ratio_floor_bytes: 0,
            ratio_of_announced: false,
            max_decoder_memory: None,
        }
    }

    /// Check the output produced so far against the size of the input.
    pub fn check_output(&self, produced: u64, packed: u64) -> Result<()> {
        self.check_total(produced)?;
        match self.max_ratio {
            Some(ratio)
                if produced > self.ratio_floor_bytes && produced / packed.max(1) > ratio =>
            {
                Err(Error::limit(format!(
                    "compression ratio exceeds {ratio}:1; this looks like a decompression bomb"
                )))
            }
            _ => Ok(()),
        }
    }

    fn check_total(&self, produced: u64) -> Result<()> {
        match self.max_total_bytes {
            Some(max) if produced > max => Err(Error::limit(format!(
                "output exceeds the limit of {max} bytes"
            ))),
            _ => Ok(()),
        }
    }

    /// Call with the amount of memory an archive asks for before allocating it. If
    /// one entry needs several decoders at a time, ask for all of them at once.
    pub fn check_decoder_memory(&self, needed: u64) -> Result<()> {
        match self.max_decoder_memory {
            Some(max) if needed > max => Err(Error::limit(format!(
                "unpacking needs {} MiB of memory, more than the limit of {} MiB",
                needed.div_ceil(1 << 20),
                max >> 20
            ))),
            _ => Ok(()),
        }
    }

    /// Call regularly while building the list of entries, not only at the end:
    /// a small file can describe more entries than fit into memory.
    pub fn check_entries(&self, count: u64) -> Result<()> {
        match self.max_entries {
            Some(max) if count > max => {
                Err(Error::limit(format!("archive has more than {max} entries")))
            }
            _ => Ok(()),
        }
    }
}

/// Adds up the unpacked data one operation produces, on all its threads, and
/// checks it against the [`Limits`].
#[derive(Debug, Default)]
pub struct OutputMeter {
    packed: u64,
    announced: Option<u64>,
    produced: AtomicU64,
}

impl OutputMeter {
    /// `packed` is the size of what is being unpacked.
    pub fn new(packed: u64) -> Self {
        OutputMeter {
            packed,
            ..OutputMeter::default()
        }
    }

    /// `announced` is the sum of the sizes that the entries state, if all of them
    /// do.
    pub(crate) fn expecting(self, announced: Option<u64>) -> Self {
        OutputMeter { announced, ..self }
    }

    /// Whether what is announced is too much already, so that there is no need to
    /// begin.
    pub(crate) fn check_announced(&self, limits: &Limits) -> Result<()> {
        self.check(self.announced.unwrap_or(0), limits)
    }

    /// Call for all data before it is written anywhere or kept in memory.
    pub fn add(&self, bytes: u64, limits: &Limits) -> Result<()> {
        let before = self.produced.fetch_add(bytes, Ordering::Relaxed);
        self.check(before.saturating_add(bytes), limits)
    }

    fn check(&self, produced: u64, limits: &Limits) -> Result<()> {
        if self.is_announced(produced) && !limits.ratio_of_announced {
            return limits.check_total(produced);
        }
        limits.check_output(produced, self.packed)
    }

    fn is_announced(&self, produced: u64) -> bool {
        self.announced
            .is_some_and(|announced| produced <= announced)
    }

    /// Whether there is more output than the entries said there would be.
    pub(crate) fn is_surprising(&self) -> bool {
        !self.is_announced(self.produced())
    }

    pub fn produced(&self) -> u64 {
        self.produced.load(Ordering::Relaxed)
    }
}

static DECODER_MEMORY: LazyLock<u64> = LazyLock::new(|| {
    let installed = installed_memory().unwrap_or(8 << 30);
    (installed / 4).clamp(256 << 20, 4 << 30)
});

/// Bytes of memory in this computer, or that this container may use.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn installed_memory() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let total = info
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?;
    let total = total.trim().strip_suffix("kB")?.trim_end();
    let total = total.parse::<u64>().ok()?.saturating_mul(1024);
    // "max" stands for no limit.
    let allowed = std::fs::read_to_string("/sys/fs/cgroup/memory.max").ok();
    let allowed = allowed.and_then(|allowed| allowed.trim().parse().ok());
    Some(allowed.unwrap_or(total).min(total))
}

#[cfg(windows)]
fn installed_memory() -> Option<u64> {
    let status = winsafe::GlobalMemoryStatusEx().ok()?;
    Some(status.ullTotalPhys)
}

/// macOS tells it only through functions that are unsafe to call.
#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
fn installed_memory() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn is_refused(result: Result<()>) -> bool {
        result.is_err_and(|e| e.code() == ErrorCode::LimitExceeded)
    }

    #[test]
    fn a_ratio_that_no_real_file_has_is_refused() {
        let limits = Limits::default();
        // Small files may compress extremely well.
        limits.check_output(100 << 20, 100).unwrap();
        // 42 GiB out of 1 MiB is not plausible.
        assert!(is_refused(limits.check_output(42 << 30, 1 << 20)));
        // A large, well compressed file is fine.
        limits.check_output(42 << 30, 1 << 30).unwrap();
        Limits::unlimited().check_output(u64::MAX, 0).unwrap();
        let tight = Limits {
            max_total_bytes: Some(10),
            ..Limits::default()
        };
        assert!(is_refused(tight.check_output(11, 11)));
    }

    #[test]
    fn a_meter_adds_up_what_all_threads_produce() {
        let limits = Limits {
            max_total_bytes: Some(1000),
            ..Limits::default()
        };
        let meter = OutputMeter::new(10);
        std::thread::scope(|scope| {
            for _ in 0..10 {
                scope.spawn(|| meter.add(100, &limits).unwrap());
            }
        });
        assert_eq!(meter.produced(), 1000);
        assert!(is_refused(meter.add(1, &limits)));
        assert!(is_refused(meter.add(u64::MAX, &limits)));
    }

    #[test]
    fn announced_output_may_have_any_ratio() {
        const IMAGE: u64 = 42 << 30;
        let limits = Limits::default();
        let meter = |announced| OutputMeter::new(100).expecting(announced);
        let honest = meter(Some(IMAGE));
        honest.check_announced(&limits).unwrap();
        honest.add(IMAGE, &limits).unwrap();
        assert!(!honest.is_surprising());
        // Beyond that, the archive is not to be trusted any more.
        assert!(is_refused(honest.add(1, &limits)));
        assert!(honest.is_surprising());
        meter(None).check_announced(&limits).unwrap();
        assert!(is_refused(meter(None).add(IMAGE, &limits)));

        let strict = Limits {
            ratio_of_announced: true,
            ..Limits::default()
        };
        assert!(is_refused(honest.check_announced(&strict)));
        let tight = Limits {
            max_total_bytes: Some(IMAGE - 1),
            ..Limits::default()
        };
        assert!(is_refused(honest.check_announced(&tight)));
    }

    #[test]
    fn memory_for_decoders_depends_on_the_computer() {
        let limits = Limits::default();
        let max = limits.max_decoder_memory.unwrap();
        assert!((256 << 20..=4 << 30).contains(&max));
        if cfg!(any(target_os = "linux", windows)) {
            let installed = installed_memory().unwrap();
            assert!(installed > 100 << 20, "{installed}");
        }
        limits.check_decoder_memory(max).unwrap();
        assert!(is_refused(limits.check_decoder_memory(max + 1)));
        Limits::unlimited().check_decoder_memory(u64::MAX).unwrap();
    }
}
