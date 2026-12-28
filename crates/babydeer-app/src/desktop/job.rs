//! Jobs in the background: started with one request, observed through events and
//! influenced from outside.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use babydeer_core::{CancelToken, Error, ErrorCode, display::visible};
use serde::Serialize;

use crate::{
    jobs::{Algorithm, Answer, FileFacts, JobProgress, Listener, Question, Report, Work},
    problem::Problem,
};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum JobEvent {
    Progress(JobProgress),
    Question {
        id: u64,
        question: Question,
    },
    /// The last one.
    Finished {
        result: JobResult,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Done,
    /// Part of the work was done.
    Incomplete,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobResult {
    pub outcome: Outcome,
    /// Why the whole job failed.
    pub error: Option<Problem>,
    /// Single files that failed.
    pub problems: Vec<Problem>,
    /// Things worth knowing although nothing failed.
    pub warnings: Vec<Problem>,
    pub files: u64,
    pub bytes: u64,
    /// Folder the files were extracted to, if it is the same for all archives.
    #[serde(with = "crate::paths")]
    pub destination: Option<PathBuf>,
    /// Files or folders created, for "Show in folder".
    #[serde(with = "crate::paths")]
    pub outputs: Vec<PathBuf>,
    /// Final file paths for this window's extraction history only.
    #[serde(with = "crate::paths")]
    pub written: Vec<PathBuf>,
    pub fully_extracted: bool,
    /// Size of the created archive.
    pub output_size: Option<u64>,
    pub seconds: f64,
    pub hashes: Vec<Checksum>,
}

/// A checksum, and what it should be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Checksum {
    /// A file, or a path in an archive.
    pub path: String,
    pub algorithm: Algorithm,
    /// `None` if the file is missing or cannot be read.
    pub value: Option<String>,
    /// For lists of checksums.
    pub expected: Option<String>,
}

impl JobResult {
    pub(super) fn failed(error: Error) -> Self {
        JobResult {
            outcome: if error.is_cancelled() {
                Outcome::Cancelled
            } else {
                Outcome::Failed
            },
            error: Some(error).filter(|e| !e.is_cancelled()).map(Problem::from),
            problems: Vec::new(),
            warnings: Vec::new(),
            files: 0,
            bytes: 0,
            destination: None,
            outputs: Vec::new(),
            written: Vec::new(),
            fully_extracted: false,
            output_size: None,
            seconds: 0.0,
            hashes: Vec::new(),
        }
    }
}

impl<T: Work> From<&Report<T>> for JobResult {
    fn from(report: &Report<T>) -> Self {
        let error = report.error();
        let broken = |e: &Error| !e.is_fatal() && report.ended_by().is_some() && report.files() > 0;
        JobResult {
            outcome: match &error {
                None => Outcome::Done,
                Some(e) if e.is_cancelled() => Outcome::Cancelled,
                Some(e) if e.code() == ErrorCode::PartialFailure => Outcome::Incomplete,
                // What comes before the place where the archive breaks off is there.
                Some(e) if broken(e) => Outcome::Incomplete,
                Some(_) => Outcome::Failed,
            },
            error: error.filter(|e| !e.is_cancelled()).map(Problem::from),
            problems: report.problems(),
            warnings: report.warnings().cloned().collect(),
            files: report.files(),
            bytes: report.bytes(),
            destination: None,
            outputs: report.outputs(),
            written: Vec::new(),
            fully_extracted: false,
            output_size: report.output_size(),
            seconds: report.seconds,
            hashes: Vec::new(),
        }
    }
}

/// A job running on its own thread.
#[derive(Debug)]
pub(super) struct Job {
    pub id: u64,
    pub cancel: CancelToken,
    questions: Arc<Questions>,
}

impl Job {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Job {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            cancel: CancelToken::new(),
            questions: Arc::default(),
        }
    }

    /// Do something on a new thread. `on_event` is called from there and from the
    /// threads it starts.
    pub fn start(
        self: &Arc<Self>,
        on_event: impl Fn(JobEvent) + Send + Sync + 'static,
        work: impl FnOnce(Arc<dyn Listener>, &CancelToken) -> JobResult + Send + 'static,
    ) -> std::io::Result<()> {
        let events = Arc::new(Events {
            send: on_event,
            questions: Arc::clone(&self.questions),
        });
        let job = Arc::clone(self);
        let run = move || {
            let listener = Arc::clone(&events) as Arc<dyn Listener>;
            let work = || work(listener, &job.cancel);
            let result = catch_unwind(AssertUnwindSafe(work));
            let crashed = |_| JobResult::failed(Error::internal("the job has crashed"));
            let result = result.unwrap_or_else(crashed);
            (events.send)(JobEvent::Finished { result });
        };
        let thread = std::thread::Builder::new().name(format!("job {}", self.id));
        thread.spawn(run).map(drop)
    }

    pub fn answer(&self, question: u64, answer: Answer) {
        self.questions.answer(question, answer);
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        self.questions.close();
    }
}

/// Questions waiting for an answer.
#[derive(Debug, Default)]
struct Questions {
    state: Mutex<Waiting>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Waiting {
    last: u64,
    answer: Option<Answer>,
    closed: bool,
}

impl Questions {
    fn state(&self) -> MutexGuard<'_, Waiting> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answer(&self, question: u64, answer: Answer) {
        let mut state = self.state();
        if state.last == question {
            state.answer = Some(answer);
            self.changed.notify_all();
        }
    }

    fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }

    fn ask(&self, tell: impl FnOnce(u64)) -> Answer {
        let mut state = self.state();
        state.last += 1;
        state.answer = None;
        let id = state.last;
        // The answer may come before this function waits for it.
        drop(state);
        tell(id);
        let mut state = self.state();
        loop {
            if state.closed {
                return Answer::Cancel;
            }
            if let Some(answer) = state.answer.take() {
                // Late answers to this question are for nobody.
                state.last += 1;
                return answer;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Passes on what happens in a job. Names are written so that people see all of them.
struct Events<F> {
    send: F,
    questions: Arc<Questions>,
}

fn shown(name: &Option<String>) -> Option<String> {
    name.as_deref().map(|name| visible(name).into_owned())
}

impl<F: Fn(JobEvent) + Send + Sync> Listener for Events<F> {
    fn progress(&self, progress: &JobProgress) {
        (self.send)(JobEvent::Progress(JobProgress {
            current: shown(&progress.current),
            archive: shown(&progress.archive),
            ..progress.clone()
        }));
    }

    fn can_ask(&self) -> bool {
        true
    }

    fn ask(&self, question: &Question) -> Answer {
        let facts = |file: &FileFacts| FileFacts {
            path: visible(&file.path).into_owned(),
            ..file.clone()
        };
        let question = match question {
            Question::Password {
                archive,
                entry,
                retry,
            } => Question::Password {
                archive: visible(archive).into_owned(),
                entry: shown(entry),
                retry: *retry,
            },
            Question::Review {
                archive,
                entries,
                count,
                other,
                restrict,
            } => Question::Review {
                archive: visible(archive).into_owned(),
                entries: entries
                    .iter()
                    .map(|name| visible(name).into_owned())
                    .collect(),
                count: *count,
                other: *other,
                restrict: *restrict,
            },
            Question::Conflict { existing, incoming } => Question::Conflict {
                existing: facts(existing),
                incoming: facts(incoming),
            },
        };
        self.questions
            .ask(|id| (self.send)(JobEvent::Question { id, question }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn questions_wait_for_their_own_answer() {
        let (sender, events) = mpsc::channel();
        let question = Question::Password {
            archive: "a\u{202e}.zip".into(),
            entry: None,
            retry: false,
        };
        let job = Arc::new(Job::new());
        job.start(
            move |event| sender.send(event).unwrap(),
            move |listener, _| {
                let first = listener.ask(&question);
                let second = listener.ask(&question);
                assert_eq!((first, second), (Answer::Skip, Answer::Cancel));
                JobResult::failed(Error::cancelled())
            },
        )
        .unwrap();
        let next = || match events.recv().unwrap() {
            JobEvent::Question { id, question } => (id, question),
            other => panic!("{other:?}"),
        };
        let (first, question) = next();
        let Question::Password { archive, .. } = question else {
            panic!("{question:?}");
        };
        assert_eq!(archive, r"a\u{202e}.zip");
        job.answer(first + 1, Answer::Cancel);
        job.answer(first, Answer::Skip);
        let (second, _) = next();
        assert_ne!(first, second);
        job.answer(first, Answer::Skip);
        job.cancel();
        let JobEvent::Finished { result } = events.recv().unwrap() else {
            panic!("the job goes on");
        };
        assert_eq!((result.outcome, result.error), (Outcome::Cancelled, None));
        assert!(events.recv().is_err());
    }

    #[test]
    fn a_crash_is_a_result_as_well() {
        let (sender, events) = mpsc::channel();
        let crash = |_: Arc<dyn Listener>, _: &CancelToken| panic!("on purpose");
        let job = Arc::new(Job::new());
        job.start(move |event| sender.send(event).unwrap(), crash)
            .unwrap();
        let JobEvent::Finished { result } = events.recv().unwrap() else {
            panic!("the job goes on");
        };
        assert_eq!(result.error.unwrap().code, "internal_error");
    }
}
