//! Scan decoded files in one pass. The scanner sees only a name and a bounded
//! buffer, never the archive password. Never count a partial scan as complete.
use std::io::Read;

use babydeer_core::{
    Ctx, Entry, Error, Result,
    ctx::OutputMeter,
    reader::{Flow, MeteredReader, Selection},
};

use super::Desktop;

#[derive(Debug, Default)]
pub struct ScanReport {
    pub checked: usize,
    pub skipped: usize,
    pub detection: Option<String>,
}

impl Desktop {
    /// The callback returns None if the local scanner could not scan this file.
    pub fn scan_members(
        &self,
        id: u64,
        mut scan: impl FnMut(&str, &[u8]) -> Option<bool>,
    ) -> Result<ScanReport> {
        const PER_FILE: u64 = 16 << 20;
        const TOTAL: u64 = 512 << 20;
        let mut control = self.control();
        let mut budget = control.limits.max_total_bytes.unwrap_or(TOTAL).min(TOTAL);
        control.limits.max_total_bytes = Some(budget);
        let ctx = Ctx::builder()
            .cancel(control.cancel.clone())
            .limits(control.limits)
            .build();
        self.archive(id)?
            .read(&self.shared.app, &control, |archive| {
                let mut report = ScanReport::default();
                let mut selected = Vec::new();
                for file in archive.entries() {
                    ctx.check_cancelled()?;
                    if file.is_dir() {
                        continue;
                    }
                    report.skipped += 1;
                    let size = file.size.unwrap_or(PER_FILE);
                    if file.is_file()
                        && size != 0
                        && size <= PER_FILE
                        && size <= budget
                        && selected.len() < 4096
                    {
                        selected.push(file.index);
                        budget -= size;
                    }
                }
                let selection = Selection::from_iter(selected);
                if selection.is_empty() {
                    return Ok(report);
                }
                let meter = OutputMeter::new(archive.packed_size());
                archive.read_entries(
                    &selection,
                    &ctx,
                    &mut |file: &Entry, reader: &mut dyn Read| {
                        let mut bytes = Vec::new();
                        let mut data = MeteredReader::new(reader, &meter, &ctx).take(PER_FILE + 1);
                        if let Err(e) = data.read_to_end(&mut bytes) {
                            let e = Error::from(e);
                            return if e.is_fatal() {
                                Err(e)
                            } else {
                                Ok(Flow::Continue)
                            };
                        }
                        if bytes.is_empty() || bytes.len() as u64 > PER_FILE {
                            return Ok(Flow::Continue);
                        }
                        let Some(threat) = scan(&file.path, &bytes) else {
                            return Ok(Flow::Stop);
                        };
                        report.checked += 1;
                        report.skipped -= 1;
                        if threat {
                            report.detection = Some(
                                babydeer_core::display::visible(&file.path)
                                    .chars()
                                    .take(512)
                                    .collect(),
                            );
                            return Ok(Flow::Stop);
                        }
                        Ok(Flow::Continue)
                    },
                )?;
                Ok(report)
            })
    }
}
