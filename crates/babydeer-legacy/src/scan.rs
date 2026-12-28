//! Looking for headers at unknown places, in self-extracting programs and behind
//! damaged parts of an archive.

use std::ops::Range;

use babydeer_core::{ctx::Ctx, error::Result, source::SourceExt};

use crate::peek::Peeker;

/// Limits the work spent on searching and on checking places that turn out not to be a
/// header.
#[derive(Debug)]
pub(crate) struct Budget(u64);

impl Budget {
    /// Enough for anything but files made to waste time.
    pub fn new(file_size: u64) -> Self {
        Budget(file_size.saturating_mul(8).saturating_add(1 << 20))
    }

    /// Whether anything is left after reading `len` bytes.
    fn spend(&mut self, len: u64) -> bool {
        self.0 = self.0.saturating_sub(len);
        self.0 > 0
    }
}

/// What the headers of a format begin with.
pub(crate) struct Signature {
    /// Number of bytes that are looked at first.
    pub len: usize,
    /// Whether these bytes may be the beginning of a header.
    pub is_candidate: fn(&[u8]) -> bool,
}

/// The first place in `range` that has the signature and is accepted by `check`.
pub(crate) fn find(
    file: &mut Peeker,
    range: Range<u64>,
    signature: &Signature,
    budget: &mut Budget,
    ctx: &Ctx,
    mut check: impl FnMut(&mut Peeker, u64) -> bool,
) -> Result<Option<u64>> {
    const STEP: usize = 64 * 1024;
    let source = file.source().clone();
    let mut start = range.start;
    while start < range.end {
        ctx.check_cancelled()?;
        let part = source.read_up_to_at(start, STEP + signature.len - 1)?;
        let len = usize::try_from(range.end - start).map_or(STEP, |len| len.min(STEP));
        // Places can be searched more than once if headers point backwards.
        if !budget.spend(len as u64) {
            return Ok(None);
        }
        for (i, bytes) in part.windows(signature.len).take(len).enumerate() {
            if !(signature.is_candidate)(bytes) {
                continue;
            }
            let at = start + i as u64;
            let before = file.work();
            if check(file, at) {
                return Ok(Some(at));
            }
            // A header names the sizes of others that belong to it, so that a short one
            // can lead through a large part of the file.
            if !budget.spend(file.work() - before) {
                return Ok(None);
            }
        }
        start += STEP as u64;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn the_work_is_limited() {
        let len = 1 << 20;
        let mut file = Peeker::new(Arc::new(vec![1u8; len as usize]));
        let signature = Signature {
            len: 1,
            is_candidate: |bytes| bytes == [1],
        };
        let mut budget = Budget::new(len);
        let mut search = |range| {
            let mut checks = 0;
            // Each place leads to a large part of the file.
            let found = find(
                &mut file,
                range,
                &signature,
                &mut budget,
                &Ctx::default(),
                |file, _| {
                    checks += 1;
                    file.get(0, 60_000).is_ok() && file.get(100_000, 60_000).is_err()
                },
            );
            assert_eq!(found.unwrap(), None);
            checks
        };
        assert!((10..50).contains(&search(0..len)));
        assert!(search(0..len) <= 1);
    }
}
