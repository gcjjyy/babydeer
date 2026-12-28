//! Testing archives: which entries are intact, and which password is right.

use std::{
    collections::{BTreeSet, HashSet},
    io::{self, Read},
    sync::{Arc, Mutex, PoisonError},
};

use serde::Serialize;

use crate::{
    ctx::{Ctx, OutputMeter},
    engine::Archive,
    entry::Entry,
    error::{Error, ErrorCode, Result},
    extract::EntryFailure,
    password::Password,
    reader::{ArchiveReader, Flow, MeteredReader, Selection, classify},
};

/// Decode at most this much to find out whether a password is right.
const PASSWORD_SAMPLE_LEN: u64 = 64 << 20;

#[derive(Debug, Default, Serialize)]
pub struct TestReport {
    /// Files that are intact.
    pub files: u64,
    /// Everything that has been unpacked.
    pub bytes: u64,
    pub failures: Vec<EntryFailure>,
    /// Why the test ended before all entries had their turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<Error>,
}

impl TestReport {
    pub fn is_ok(&self) -> bool {
        self.failures.is_empty() && self.stopped_by.is_none()
    }
}

/// Which parts of a damaged archive are still good.
#[derive(Debug, Default)]
pub struct Salvage {
    /// Entries that can be decoded completely and without errors.
    pub intact: BTreeSet<usize>,
    /// Failures include entries behind the point where the archive breaks off.
    pub report: TestReport,
}

impl Archive {
    /// Decode the selected entries and verify their checksums, on several
    /// threads if the format allows it.
    ///
    /// An `Err` means that nothing has been tested. Once the test has begun,
    /// whatever ends it early is in the report, next to the results so far.
    pub fn test(&mut self, selection: &Selection, ctx: &Ctx) -> Result<TestReport> {
        Ok(self.verify(selection, ctx)?.report)
    }

    /// Decode everything as far as possible and tell what is intact. Open the
    /// archive with [`OpenOptions::lenient`] to get the most out of it.
    ///
    /// [`OpenOptions::lenient`]: crate::format::OpenOptions::lenient
    pub fn salvage(&mut self, ctx: &Ctx) -> Result<Salvage> {
        let Salvage { mut intact, report } = self.verify(&Selection::All, ctx)?;
        let mut failures = report.failures;
        if let Some(e) = &report.stopped_by {
            if e.is_fatal() {
                return Err(e.clone());
            }
            let failed: HashSet<usize> = failures.iter().map(|f| f.index).collect();
            let unknown = |e: &&Entry| !intact.contains(&e.index) && !failed.contains(&e.index);
            let unknown = self.entries().iter().filter(unknown);
            failures.extend(unknown.map(|entry| EntryFailure::new(entry, e)));
        }
        // A hard link is worth as much as the file it stands for.
        let data = self.link_targets();
        let is_link = |e: &&Entry| e.meta.kind.data_source().is_some();
        for link in self.entries().iter().filter(is_link) {
            let is_good = data.get(&link.index).is_some_and(|i| intact.contains(i));
            if !is_good && intact.remove(&link.index) {
                let e = Error::corrupt("the file this link refers to is damaged or missing");
                failures.push(EntryFailure::new(link, &e));
            }
        }
        failures.sort_by_key(|f| f.index);
        Ok(Salvage {
            intact,
            report: TestReport { failures, ..report },
        })
    }

    fn verify(&mut self, selection: &Selection, ctx: &Ctx) -> Result<Salvage> {
        self.passwords.begin_operation();
        if *selection != Selection::All {
            self.list(ctx)?;
        }
        let mut announced = None;
        if self.reader.is_listed() {
            let entries = self.entries().iter();
            let count = entries.filter(|e| selection.contains(e.index)).count();
            announced = self.unpacked_size(selection);
            ctx.set_totals(announced, Some(count as u64));
        } else {
            ctx.begin(None, None, Some(self.packed_size()));
        }
        let meter = OutputMeter::new(self.packed_size()).expecting(announced);
        let salvage = Mutex::new(Salvage::default());
        let result = self.divide(
            selection,
            ctx,
            |_| None::<()>,
            |reader, part, ctx| verify_with(reader, part, &meter, &salvage, ctx),
        );
        let mut salvage = salvage.into_inner().unwrap_or_else(PoisonError::into_inner);
        salvage.report.bytes = meter.produced();
        salvage.report.failures.sort_by_key(|f| f.index);
        salvage.report.stopped_by = result.err().map(classify);
        ctx.emit();
        Ok(salvage)
    }

    /// Find out the password by decoding a file; `None` if nothing is
    /// encrypted.
    ///
    /// Some old ciphers accept one in 256 wrong passwords at first. That is
    /// noticed here, so that the next password gets its chance.
    pub fn find_password(&mut self, ctx: &Ctx) -> Result<Option<Password>> {
        self.passwords.begin_operation();
        self.list(ctx)?;
        let passwords = Arc::clone(&self.passwords);
        let info = self.info();
        let encrypted = |e: &&Entry| e.encrypted && e.is_file() && e.size != Some(0);
        let mut candidates = self.entries().iter().filter(encrypted);
        // In a solid archive a later file is expensive to get at.
        let sample = if info.solid {
            candidates.next()
        } else {
            candidates.min_by_key(|e| e.size.unwrap_or(u64::MAX))
        };
        let Some((index, size)) = sample.map(|e| (e.index, e.size)) else {
            let locked = info.encrypted || info.names_encrypted;
            return Ok(passwords.current().filter(|_| locked));
        };
        let whole = size.is_some_and(|s| s <= PASSWORD_SAMPLE_LEN);
        let limit = if whole { u64::MAX } else { 1 << 20 };
        let quiet = ctx.quiet_child();
        loop {
            let meter = OutputMeter::new(self.packed_size());
            let mut result = Ok(());
            let mut decode = |_: &Entry, data: &mut dyn Read| {
                let data = MeteredReader::new(data, &meter, &quiet);
                result = io::copy(&mut data.take(limit), &mut io::sink())
                    .map(drop)
                    .map_err(Error::from);
                Ok(Flow::Stop)
            };
            let sample = Selection::from_iter([index]);
            let read = self.reader.read_entries(&sample, &quiet, &mut decode);
            read.map_err(classify)?;
            let Err(e) = result else {
                return Ok(passwords.verified().or_else(|| passwords.current()));
            };
            let garbage = matches!(
                e.code(),
                ErrorCode::ChecksumMismatch | ErrorCode::Corrupt | ErrorCode::Truncated
            );
            match passwords.verified().filter(|_| garbage) {
                Some(password) if passwords.reject(&password) => {}
                Some(password) => return Ok(Some(password)),
                None => return Err(e),
            }
        }
    }

    /// The password of an encrypted archive, for entries that are packed anew.
    /// `given` has to be the same if there is one, because an archive with two
    /// passwords is of no use to anybody.
    pub(super) fn own_password(&mut self, given: Option<&Password>, ctx: &Ctx) -> Result<Password> {
        if let Some(password) = given {
            self.passwords.offer(password.clone());
        }
        let own = self.find_password(ctx)?.ok_or_else(|| {
            Error::new(
                ErrorCode::PasswordRequired,
                "the password of the archive is required",
            )
        })?;
        if given.is_some_and(|given| *given != own) {
            return Err(Error::new(
                ErrorCode::WrongPassword,
                "the archive has another password",
            ));
        }
        Ok(own)
    }
}

fn verify_with(
    reader: &mut dyn ArchiveReader,
    selection: &Selection,
    meter: &OutputMeter,
    salvage: &Mutex<Salvage>,
    ctx: &Ctx,
) -> Result<()> {
    let mut buffer = vec![0; 128 * 1024];
    reader.read_entries(selection, ctx, &mut |entry: &Entry, data: &mut dyn Read| {
        ctx.start_entry(&entry.path);
        let mut data = MeteredReader::new(data, meter, ctx);
        let result = loop {
            match data.read(&mut buffer) {
                Ok(0) => break Ok(()),
                Ok(n) => ctx.advance(n as u64),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => break Err(Error::from(e)),
            }
        };
        if let Err(e) = &result
            && e.is_fatal()
        {
            return Err(e.clone());
        }
        ctx.finish_entry(&entry.path, result.as_ref().map(|_| ()));
        let mut salvage = salvage.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Ok(()) => {
                salvage.report.files += u64::from(entry.is_file());
                salvage.intact.insert(entry.index);
            }
            Err(e) => salvage.report.failures.push(EntryFailure::new(entry, &e)),
        }
        Ok(Flow::Continue)
    })
}
