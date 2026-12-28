//! What all parts of an operation share: cancellation, pausing, progress, warnings
//! and limits.

use std::{
    fmt,
    num::NonZeroUsize,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::error::{Error, Result};
pub use crate::limits::{Limits, OutputMeter};

/// Minimum time between two progress notifications.
const PROGRESS_INTERVAL_MS: u64 = 50;
const UNKNOWN: u64 = u64::MAX;

const CANCELLED: u8 = 1;
const PAUSED: u8 = 2;
/// Set by the first pause and never cleared; operations that are never paused
/// need not take the lock to find out how long they rested.
const EVER_PAUSED: u8 = 4;

/// Stops a running operation, or makes it rest for a while. Clones share the
/// same state.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<Control>);

#[derive(Debug, Default)]
struct Control {
    /// Combination of the flags above. Workers look at this very often, the
    /// lock is only for those who have to wait.
    flags: AtomicU8,
    rest: Mutex<Rest>,
    changed: Condvar,
}

/// Time spent paused.
#[derive(Debug, Default)]
struct Rest {
    since: Option<Instant>,
    /// Sum of all earlier pauses.
    before: Duration,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stop the operation, even if it is paused at the moment.
    pub fn cancel(&self) {
        let _rest = self.rest();
        self.0.flags.fetch_or(CANCELLED, Ordering::Relaxed);
        self.0.changed.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.has(CANCELLED)
    }

    /// Make the operation wait at its next opportunity.
    pub fn pause(&self) {
        let mut rest = self.rest();
        rest.since.get_or_insert_with(Instant::now);
        self.0
            .flags
            .fetch_or(PAUSED | EVER_PAUSED, Ordering::Relaxed);
    }

    pub fn resume(&self) {
        let mut rest = self.rest();
        if let Some(since) = rest.since.take() {
            rest.before += since.elapsed();
        }
        self.0.flags.fetch_and(!PAUSED, Ordering::Relaxed);
        self.0.changed.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        self.has(PAUSED)
    }

    /// Wait while paused. Returns `false` once the operation is cancelled.
    pub fn may_proceed(&self) -> bool {
        if !self.has(CANCELLED | PAUSED) {
            return true;
        }
        let mut rest = self.rest();
        while self.is_paused() && !self.is_cancelled() {
            rest = self
                .0
                .changed
                .wait(rest)
                .unwrap_or_else(PoisonError::into_inner);
        }
        !self.is_cancelled()
    }

    /// Total time spent paused so far.
    pub fn paused_time(&self) -> Duration {
        if !self.has(EVER_PAUSED) {
            return Duration::ZERO;
        }
        let rest = self.rest();
        rest.before + rest.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    fn has(&self, flags: u8) -> bool {
        self.0.flags.load(Ordering::Relaxed) & flags != 0
    }

    fn rest(&self) -> std::sync::MutexGuard<'_, Rest> {
        self.0.rest.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Something noteworthy that did not stop the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    /// Stable identifier, e.g. `renamed_unsafe_name`.
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Progress {
    /// Unpacked bytes processed so far.
    pub done_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    pub done_entries: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_entries: Option<u64>,
    /// Position in the packed data; the only measure when unpacked sizes are
    /// unknown.
    pub done_input: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_input: Option<u64>,
    /// Entry being processed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub elapsed_ms: u64,
}

impl Progress {
    /// Completed share between 0 and 1, when the total is known.
    pub fn fraction(&self) -> Option<f64> {
        match self.total_bytes {
            Some(0) | None => match (self.total_input, self.total_entries) {
                (Some(total), _) if total > 0 => {
                    Some((self.done_input as f64 / total as f64).min(1.0))
                }
                (_, Some(total)) if total > 0 => {
                    Some((self.done_entries as f64 / total as f64).min(1.0))
                }
                _ => None,
            },
            Some(total) => Some((self.done_bytes as f64 / total as f64).min(1.0)),
        }
    }
}

/// Receives notifications. Called from worker threads; must return quickly.
pub trait Observer: Send + Sync {
    /// Rate-limited; the final state is always delivered.
    fn progress(&self, _progress: &Progress) {}
    fn entry_finished(&self, _path: &str, _result: std::result::Result<(), &Error>) {}
    fn warning(&self, _warning: &Warning) {}
}

struct Silent;
impl Observer for Silent {}

/// Something observers are told once, unlike progress.
enum Event {
    Finished(String, std::result::Result<(), Error>),
    Warning(Warning),
}

struct Inner {
    cancel: CancelToken,
    observer: Arc<dyn Observer>,
    started: Instant,
    /// Pauses before this operation began, e.g. during an earlier step.
    paused_before: Duration,
    last_emit_ms: AtomicU64,
    done_bytes: AtomicU64,
    total_bytes: AtomicU64,
    done_entries: AtomicU64,
    total_entries: AtomicU64,
    done_input: AtomicU64,
    total_input: AtomicU64,
    current: Mutex<Option<String>>,
    warnings: Mutex<Vec<Warning>>,
    /// Events kept back, see [`Ctx::hold_back`].
    held: Mutex<Option<Vec<Event>>>,
}

/// Shared by everything taking part in one operation. Cheap to clone.
#[derive(Clone)]
pub struct Ctx {
    shared: Arc<Inner>,
    limits: Limits,
    threads: usize,
    /// Set if another thread working on the same task has failed.
    stopped: Option<Arc<AtomicBool>>,
    /// Hears about finished entries before the observer does.
    watch: Option<Arc<dyn Observer>>,
}

impl Default for Ctx {
    fn default() -> Self {
        Self::builder().build()
    }
}

impl fmt::Debug for Ctx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ctx")
            .field("progress", &self.snapshot())
            .field("cancelled", &self.shared.cancel.is_cancelled())
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub struct CtxBuilder {
    cancel: CancelToken,
    observer: Option<Arc<dyn Observer>>,
    limits: Limits,
    threads: Option<NonZeroUsize>,
}

impl fmt::Debug for CtxBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtxBuilder").finish_non_exhaustive()
    }
}

impl CtxBuilder {
    #[must_use]
    pub fn cancel(mut self, token: CancelToken) -> Self {
        self.cancel = token;
        self
    }

    #[must_use]
    pub fn observer(mut self, observer: Arc<dyn Observer>) -> Self {
        self.observer = Some(observer);
        self
    }

    #[must_use]
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Worker threads to use; 0 means one per logical CPU.
    #[must_use]
    pub fn threads(mut self, threads: usize) -> Self {
        self.threads = NonZeroUsize::new(threads);
        self
    }

    pub fn build(self) -> Ctx {
        let threads = self
            .threads
            .or_else(|| std::thread::available_parallelism().ok())
            .map_or(1, NonZeroUsize::get);
        let shared = Arc::new(Inner {
            paused_before: self.cancel.paused_time(),
            cancel: self.cancel,
            observer: self.observer.unwrap_or_else(|| Arc::new(Silent)),
            started: Instant::now(),
            last_emit_ms: AtomicU64::new(0),
            done_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(UNKNOWN),
            done_entries: AtomicU64::new(0),
            total_entries: AtomicU64::new(UNKNOWN),
            done_input: AtomicU64::new(0),
            total_input: AtomicU64::new(UNKNOWN),
            current: Mutex::new(None),
            warnings: Mutex::new(Vec::new()),
            held: Mutex::new(None),
        });
        Ctx {
            shared,
            limits: self.limits,
            threads,
            stopped: None,
            watch: None,
        }
    }
}

impl Ctx {
    pub fn builder() -> CtxBuilder {
        CtxBuilder::default()
    }

    /// A fresh context for a sub-step: same cancellation, limits and threads,
    /// but silent and with its own counters.
    pub fn quiet_child(&self) -> Ctx {
        let child = Ctx::builder()
            .cancel(self.shared.cancel.clone())
            .limits(self.limits)
            .threads(self.threads)
            .build();
        Ctx {
            stopped: self.stopped.clone(),
            ..child
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// How many threads to use for the work done with this context.
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// The same operation with another number of threads, for dividing them
    /// among parts that run at the same time.
    #[must_use]
    pub fn with_threads(&self, threads: usize) -> Ctx {
        Ctx {
            threads: threads.max(1),
            ..self.clone()
        }
    }

    /// The same operation for each of several parts that run at the same time and
    /// have to share what there is.
    pub(crate) fn divided_by(&self, parts: usize) -> Ctx {
        let parts = parts.max(1);
        let memory = self.limits.max_decoder_memory;
        Ctx {
            limits: Limits {
                max_decoder_memory: memory.map(|memory| memory / parts as u64),
                ..self.limits
            },
            ..self.with_threads(self.threads / parts)
        }
    }

    /// The same operation, with somebody else listening for finished entries.
    pub(crate) fn watched_by(&self, watch: Arc<dyn Observer>) -> Ctx {
        Ctx {
            watch: Some(watch),
            ..self.clone()
        }
    }

    /// The same operation for threads that all have to [`stop`](Self::stop) as
    /// soon as one of them fails.
    pub(crate) fn stoppable(&self) -> Ctx {
        let stopped = self.stopped.clone().unwrap_or_default();
        Ctx {
            stopped: Some(stopped),
            ..self.clone()
        }
    }

    /// Let everything end that has been given a clone of this context.
    pub(crate) fn stop(&self) {
        if let Some(stopped) = &self.stopped {
            stopped.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        let stopped = self.stopped.as_ref();
        stopped.is_some_and(|stopped| stopped.load(Ordering::Relaxed))
    }

    /// Call regularly inside long loops. Blocks while the operation is paused.
    pub fn check_cancelled(&self) -> Result<()> {
        if self.shared.cancel.may_proceed() && !self.is_stopped() {
            Ok(())
        } else {
            Err(Error::cancelled())
        }
    }

    /// Start a new step whose unpacked size is known. All counters go back to
    /// zero.
    pub fn set_totals(&self, bytes: Option<u64>, entries: Option<u64>) {
        self.begin(bytes, entries, None);
    }

    /// Start a new step. All counters go back to zero. `input` is the packed
    /// size, the measure of progress when the number of `bytes` is unknown.
    pub fn begin(&self, bytes: Option<u64>, entries: Option<u64>, input: Option<u64>) {
        let store = |cell: &AtomicU64, value: Option<u64>| {
            cell.store(value.unwrap_or(UNKNOWN), Ordering::Relaxed);
        };
        for done in [
            &self.shared.done_bytes,
            &self.shared.done_entries,
            &self.shared.done_input,
        ] {
            done.store(0, Ordering::Relaxed);
        }
        store(&self.shared.total_bytes, bytes);
        store(&self.shared.total_entries, entries);
        store(&self.shared.total_input, input);
        self.emit();
    }

    /// Position reached in the packed data. Never moves backwards.
    pub fn set_input_done(&self, position: u64) {
        self.shared
            .done_input
            .fetch_max(position, Ordering::Relaxed);
        self.emit_throttled();
    }

    pub fn start_entry(&self, path: &str) {
        *self
            .shared
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(path.to_owned());
        self.emit_throttled();
    }

    /// Record `bytes` of unpacked data as processed.
    pub fn advance(&self, bytes: u64) {
        self.shared.done_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.emit_throttled();
    }

    pub fn finish_entry(&self, path: &str, result: std::result::Result<(), &Error>) {
        self.shared.done_entries.fetch_add(1, Ordering::Relaxed);
        if let Some(watch) = &self.watch {
            watch.entry_finished(path, result);
        }
        if let Some(held) = &mut *self.held() {
            let result = result.map_err(Error::clone);
            held.push(Event::Finished(path.to_owned(), result));
        } else {
            self.shared.observer.entry_finished(path, result);
        }
        self.emit_throttled();
    }

    pub fn warn(&self, code: &'static str, message: impl Into<String>, entry: Option<&str>) {
        let warning = Warning {
            code,
            message: message.into(),
            entry: entry.map(str::to_owned),
        };
        // The lock is free again when an observer is called.
        if let Some(held) = &mut *self.held() {
            held.push(Event::Warning(warning));
        } else {
            self.deliver(warning);
        }
    }

    fn deliver(&self, warning: Warning) {
        self.shared.observer.warning(&warning);
        self.shared
            .warnings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(warning);
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<Vec<Event>>> {
        self.shared
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep warnings and finished entries to yourself until it is certain that
    /// the current step will not be done all over again. Progress is still
    /// reported.
    pub(crate) fn hold_back(&self) {
        self.held().get_or_insert_default();
    }

    /// The step counts, so report what was held back.
    pub(crate) fn release(&self) {
        let held = self.held().take();
        for event in held.into_iter().flatten() {
            match event {
                Event::Finished(path, result) => {
                    let result = result.as_ref().copied();
                    self.shared.observer.entry_finished(&path, result);
                }
                Event::Warning(warning) => self.deliver(warning),
            }
        }
    }

    /// The step will be repeated and then report everything again.
    pub(crate) fn discard(&self) {
        *self.held() = None;
    }

    /// Everything reported through [`Ctx::warn`] so far.
    pub fn warnings(&self) -> Vec<Warning> {
        self.shared
            .warnings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn done_bytes(&self) -> u64 {
        self.shared.done_bytes.load(Ordering::Relaxed)
    }

    /// Working time so far, without pauses.
    pub fn elapsed(&self) -> Duration {
        let paused = self.shared.cancel.paused_time();
        self.shared
            .started
            .elapsed()
            .saturating_sub(paused.saturating_sub(self.shared.paused_before))
    }

    pub fn snapshot(&self) -> Progress {
        let load = |cell: &AtomicU64| match cell.load(Ordering::Relaxed) {
            UNKNOWN => None,
            value => Some(value),
        };
        Progress {
            done_bytes: self.done_bytes(),
            total_bytes: load(&self.shared.total_bytes),
            done_entries: self.shared.done_entries.load(Ordering::Relaxed),
            total_entries: load(&self.shared.total_entries),
            done_input: self.shared.done_input.load(Ordering::Relaxed),
            total_input: load(&self.shared.total_input),
            current: self
                .shared
                .current
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            elapsed_ms: self.elapsed_ms(),
        }
    }

    /// Deliver the current state now, ignoring the rate limit.
    pub fn emit(&self) {
        self.shared
            .last_emit_ms
            .store(self.elapsed_ms(), Ordering::Relaxed);
        self.shared.observer.progress(&self.snapshot());
    }

    fn emit_throttled(&self) {
        let now = self.elapsed_ms();
        let last = self.shared.last_emit_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= PROGRESS_INTERVAL_MS
            && self
                .shared
                .last_emit_ms
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            self.shared.observer.progress(&self.snapshot());
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.elapsed().as_millis()).unwrap_or(u64::MAX - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<Progress>>);
    impl Observer for Recorder {
        fn progress(&self, progress: &Progress) {
            self.0.lock().unwrap().push(progress.clone());
        }
    }

    #[test]
    fn progress_is_rate_limited() {
        let recorder = Arc::new(Recorder::default());
        let ctx = Ctx::builder().observer(recorder.clone()).build();
        ctx.set_totals(Some(10_000), Some(1));
        for _ in 0..10_000 {
            ctx.advance(1);
        }
        ctx.emit();
        let seen = recorder.0.lock().unwrap();
        assert!(seen.len() < 1000, "{} notifications", seen.len());
        assert_eq!(seen.last().unwrap().fraction(), Some(1.0));
    }

    #[test]
    fn cancellation_reaches_children() {
        let token = CancelToken::new();
        let ctx = Ctx::builder().cancel(token.clone()).build();
        let child = ctx.quiet_child();
        assert!(child.check_cancelled().is_ok());
        token.cancel();
        assert!(child.check_cancelled().unwrap_err().is_cancelled());
    }

    #[test]
    fn one_of_several_threads_can_stop_the_others() {
        let ctx = Ctx::default();
        let team = ctx.stoppable();
        let member = team.with_threads(2);
        let helper = member.quiet_child();
        assert!(helper.check_cancelled().is_ok());
        team.stop();
        assert!(member.is_stopped());
        assert!(member.check_cancelled().unwrap_err().is_cancelled());
        assert!(helper.check_cancelled().unwrap_err().is_cancelled());
        // The operation itself goes on, for example to clean up.
        assert!(ctx.check_cancelled().is_ok());
    }

    #[test]
    fn a_step_that_is_repeated_reports_everything_once() {
        #[derive(Default)]
        struct Told(Mutex<Vec<String>>);
        impl Observer for Told {
            fn entry_finished(&self, path: &str, result: std::result::Result<(), &Error>) {
                let line = format!("{path} {}", result.is_ok());
                self.0.lock().unwrap().push(line);
            }
            fn warning(&self, warning: &Warning) {
                self.0.lock().unwrap().push(warning.code.to_owned());
            }
        }
        let told = Arc::new(Told::default());
        let ctx = Ctx::builder().observer(told.clone()).build();
        let step = |ctx: &Ctx| {
            ctx.warn("odd", "", None);
            ctx.finish_entry("a", Ok(()));
            ctx.finish_entry("b", Err(&Error::corrupt("")));
        };
        ctx.hold_back();
        step(&ctx.with_threads(2));
        assert!(told.0.lock().unwrap().is_empty() && ctx.warnings().is_empty());
        assert_eq!(ctx.snapshot().done_entries, 3 - 1);
        ctx.discard();
        ctx.hold_back();
        step(&ctx);
        ctx.release();
        ctx.warn("later", "", None);
        ctx.release();
        let expected = ["odd", "a true", "b false", "later"];
        assert_eq!(*told.0.lock().unwrap(), expected);
        assert_eq!(ctx.warnings().len(), 2);
    }

    #[test]
    fn a_paused_operation_waits_and_the_clock_stands_still() {
        let token = CancelToken::new();
        let ctx = Ctx::builder().cancel(token.clone()).build();
        token.pause();
        assert!(token.is_paused());
        let worker = {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                ctx.check_cancelled().unwrap();
                ctx.elapsed()
            })
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!worker.is_finished());
        token.resume();
        let elapsed = worker.join().unwrap();
        assert!(elapsed < Duration::from_millis(250), "{elapsed:?}");
        assert!(!token.is_paused());

        // The pause belongs to the operation it interrupted, not to the next.
        let next = Ctx::builder().cancel(token.clone()).build();
        std::thread::sleep(Duration::from_millis(20));
        assert!(next.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn cancelling_ends_a_pause() {
        let token = CancelToken::new();
        token.pause();
        let worker = {
            let ctx = Ctx::builder().cancel(token.clone()).build();
            std::thread::spawn(move || ctx.check_cancelled())
        };
        std::thread::sleep(Duration::from_millis(30));
        token.cancel();
        assert!(worker.join().unwrap().unwrap_err().is_cancelled());
    }

    #[test]
    fn fraction_falls_back_to_entries() {
        let mut p = Progress {
            total_entries: Some(4),
            done_entries: 1,
            ..Default::default()
        };
        assert_eq!(p.fraction(), Some(0.25));
        p.total_entries = None;
        assert_eq!(p.fraction(), None);
    }
}
