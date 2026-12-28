//! One measure of progress for a job of many steps.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{Observer, Progress, Warning};
use serde::Serialize;

use super::Listener;
use crate::problem::Problem;

/// How far a job is.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    /// Unpacked bytes. Data that is read twice, for example to test a new
    /// archive, counts twice.
    pub done_bytes: u64,
    /// An estimate if several archives are processed.
    pub total_bytes: Option<u64>,
    pub done_files: u64,
    pub total_files: Option<u64>,
    /// Entry or file being processed.
    pub current: Option<String>,
    /// Name of the archive, if several are processed.
    pub archive: Option<String>,
    /// Bytes per second, averaged over the last seconds.
    pub speed: u64,
    /// Estimated seconds left.
    pub remaining: Option<u64>,
    /// Finished part of the whole job, from 0 to 1. Never goes back.
    #[serde(skip)]
    pub fraction: f64,
}

/// Averaging over less makes the number jump.
const SPEED_WINDOW_MS: u64 = 3000;
/// Estimates based on less are worthless.
const MIN_WORK_MS: u64 = 1000;

/// How much of an archive's share its opening gets if that means reading it as a
/// whole.
const OPENING_PART: f64 = 0.25;

/// What a step is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Opening an archive. Takes no time worth mentioning, except for streams,
    /// which have to be decompressed to find out what is in them.
    Opening,
    Work,
    /// Goes through files that were counted by the step before.
    Again,
}

/// Combines the progress of all steps.
///
/// Every item has a share of the whole that depends on the size of the archive,
/// since how much is in it is only known once it is open. Its steps divide that
/// share among themselves.
pub(super) struct Tracker {
    listener: Arc<dyn Listener>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    archive: Option<String>,
    /// Share of the current item, and of all items before it.
    share: f64,
    finished: f64,
    /// Part of the current item that is taken by finished or running steps.
    begun: f64,
    /// What the step before gives back because it had nothing to do.
    unused: f64,
    /// Number of the running step; reports of earlier ones may come late.
    step: u32,
    last: JobProgress,
    worked_ms: u64,
    samples: VecDeque<(u64, u64)>,
    warnings: Vec<Problem>,
}

struct Step {
    tracker: Arc<Tracker>,
    number: u32,
    /// Where this step begins, and how much of the whole job it is.
    from: f64,
    share: f64,
    /// What earlier steps have done.
    bytes: u64,
    files: u64,
    worked_ms: u64,
    kind: Kind,
}

impl Tracker {
    pub fn new(listener: Arc<dyn Listener>) -> Self {
        Tracker {
            listener,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `name` is only given if there are several.
    pub fn begin_item(&self, name: Option<String>, share: f64) {
        let mut state = self.state();
        state.finished += state.share;
        state.share = share;
        state.begun = 0.0;
        state.unused = 0.0;
        state.archive = name;
    }

    /// `part` is the part of what is left of the current item.
    pub fn begin_step(self: &Arc<Self>, kind: Kind, part: f64) -> Arc<dyn Observer> {
        let mut state = self.state();
        state.begun -= std::mem::take(&mut state.unused);
        let part = (1.0 - state.begun) * part;
        let from = state.finished + state.share * state.begun;
        state.begun += part;
        state.step += 1;
        if kind == Kind::Opening {
            state.unused = part;
        }
        Arc::new(Step {
            tracker: Arc::clone(self),
            number: state.step,
            from,
            share: state.share * part,
            bytes: state.last.done_bytes,
            files: state.last.done_files,
            worked_ms: state.worked_ms,
            kind,
        })
    }

    pub fn begin_opening(self: &Arc<Self>) -> Arc<dyn Observer> {
        self.begin_step(Kind::Opening, OPENING_PART)
    }

    pub fn warn(&self, problem: Problem) {
        self.listener.warning(&problem);
        self.state().warnings.push(problem);
    }

    pub fn take_warnings(&self) -> Vec<Problem> {
        std::mem::take(&mut self.state().warnings)
    }

    /// Whether nothing is known to be missing or wrong in what was read or written. Only
    /// then the original may go.
    pub fn took_everything(&self) -> bool {
        const DOUBTFUL: [&str; 3] = ["changed_while_reading", "incomplete_source", "missing_end"];
        let state = self.state();
        let doubtful = |code: &str| code.starts_with("skipped_") || DOUBTFUL.contains(&code);
        !state.warnings.iter().any(|w| doubtful(w.code))
    }

    fn update(&self, step: &Step, progress: &Progress) {
        let mut state = self.state();
        if step.number != state.step {
            return;
        }
        let now = step.worked_ms + progress.elapsed_ms;
        let done = step.bytes + progress.done_bytes;
        state.worked_ms = now;
        state.samples.push_back((now, done));
        while state
            .samples
            .get(1)
            .is_some_and(|(at, _)| at + SPEED_WINDOW_MS <= now)
        {
            state.samples.pop_front();
        }
        let speed = match state.samples.front() {
            Some((at, bytes)) if now > *at => (done - bytes) * 1000 / (now - at),
            _ => 0,
        };

        let own = progress.fraction().unwrap_or(0.0);
        if own > 0.0 {
            state.unused = 0.0;
        }
        let fraction = (step.from + step.share * own)
            .min(1.0)
            .max(state.last.fraction);
        // Derived from the fraction, so that both always say the same.
        let total = if fraction > 0.0 && done > 0 {
            Some((done as f64 / fraction).round() as u64)
        } else {
            progress
                .total_bytes
                .filter(|_| step.share > 0.0)
                .map(|bytes| step.bytes + (bytes as f64 / step.share).round() as u64)
        };
        let total = total.map(|t| t.max(done));
        let remaining = match total {
            Some(total) if speed > 0 && now >= MIN_WORK_MS => {
                Some(((total - done) as f64 / speed as f64).ceil() as u64)
            }
            _ => None,
        };
        let several = state.archive.is_some();
        state.last = JobProgress {
            done_bytes: done,
            total_bytes: total,
            done_files: match step.kind {
                Kind::Work => step.files + progress.done_entries,
                _ => step.files,
            },
            total_files: match step.kind {
                _ if several => None,
                Kind::Work => progress.total_entries.map(|n| step.files + n),
                _ => state.last.total_files,
            },
            current: progress.current.clone(),
            archive: state.archive.clone(),
            speed,
            remaining,
            fraction,
        };
        let progress = state.last.clone();
        drop(state);
        self.listener.progress(&progress);
    }
}

impl Observer for Step {
    fn progress(&self, progress: &Progress) {
        self.tracker.update(self, progress);
    }

    fn warning(&self, warning: &Warning) {
        self.tracker.warn(Problem::from(warning));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<JobProgress>>);

    impl Listener for Recorder {
        fn progress(&self, progress: &JobProgress) {
            self.0.lock().unwrap().push(progress.clone());
        }
    }

    fn at(done: u64, total: Option<u64>, ms: u64) -> Progress {
        Progress {
            done_bytes: done,
            total_bytes: total,
            elapsed_ms: ms,
            ..Progress::default()
        }
    }

    #[test]
    fn a_single_step_reports_exact_numbers() {
        let recorder = Arc::new(Recorder::default());
        let tracker = Arc::new(Tracker::new(recorder.clone()));
        tracker.begin_item(None, 1.0);
        // Opening it was a matter of milliseconds.
        tracker.begin_opening();
        let step = tracker.begin_step(Kind::Work, 1.0);
        for (done, ms) in [(0, 0), (999, 500), (3_333_333, 1000), (10_000_000, 2000)] {
            step.progress(&at(done, Some(10_000_000), ms));
        }
        let seen = recorder.0.lock().unwrap();
        let totals: Vec<_> = seen.iter().map(|p| p.total_bytes).collect();
        assert_eq!(totals, [Some(10_000_000); 4]);
        assert_eq!(seen[2].remaining, Some(3));
        assert_eq!((seen[3].remaining, seen[3].speed), (Some(0), 5_000_000));
        assert_eq!(seen[3].fraction, 1.0);
    }

    #[test]
    fn many_steps_never_go_back() {
        let recorder = Arc::new(Recorder::default());
        let tracker = Arc::new(Tracker::new(recorder.clone()));
        for (name, share) in [("a", 0.25), ("b", 0.75)] {
            tracker.begin_item(Some(name.into()), share);
            // Reading the list of a stream only knows its place in the file.
            let list = tracker.begin_opening();
            for position in [0, 50, 100] {
                list.progress(&Progress {
                    done_input: position,
                    total_input: Some(100),
                    ..Progress::default()
                });
            }
            let work = tracker.begin_step(Kind::Work, 1.0);
            for done in [0, 400, 1000] {
                work.progress(&at(done, Some(1000), done));
            }
            // Too late, from a thread that has just noticed the end.
            list.progress(&at(5, None, 1));
        }
        let seen = recorder.0.lock().unwrap();
        assert_eq!(seen.len(), 12);
        assert!(seen.is_sorted_by(|a, b| a.fraction <= b.fraction));
        assert!(
            seen.iter()
                .all(|p| p.total_bytes.is_none_or(|t| t >= p.done_bytes))
        );
        assert!((seen[5].fraction - 0.25).abs() < 1e-9);
        assert_eq!(seen[5].archive.as_deref(), Some("a"));
        let last = seen.last().unwrap();
        assert!((last.fraction - 1.0).abs() < 1e-9);
        assert_eq!((last.done_bytes, last.total_bytes), (2000, Some(2000)));
    }
}
