//! A desktop without windows.

#![allow(dead_code, reason = "not every test needs all of it")]

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use babydeer_app::{
    App,
    desktop::{Desktop, Host, JobEvent, JobResult},
};
use babydeer_core::Result;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Remembers what it was asked to do.
#[derive(Default)]
pub struct TestHost {
    pub opened: Mutex<Vec<PathBuf>>,
    pub revealed: Mutex<Vec<PathBuf>>,
    pub archives: Mutex<Vec<PathBuf>>,
    pub copied: Mutex<Vec<PathBuf>>,
    pub changed: Mutex<Vec<(u64, String)>>,
}

impl TestHost {
    /// What was opened since the last time.
    pub fn opened(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.opened.lock().unwrap())
    }

    /// Wait until a program has changed a file, for some seconds.
    pub fn change(&self) -> Option<(u64, String)> {
        for _ in 0..200 {
            if let Some(change) = self.changed.lock().unwrap().pop() {
                return Some(change);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
}

impl Host for TestHost {
    fn open_file(&self, path: &Path) -> Result<()> {
        self.opened.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        self.revealed.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn open_archive(&self, path: &Path) -> Result<()> {
        self.archives.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn copy_files(&self, files: &[PathBuf]) -> Result<()> {
        *self.copied.lock().unwrap() = files.to_vec();
        Ok(())
    }

    fn entry_changed(&self, archive: u64, entry: &str) {
        self.changed
            .lock()
            .unwrap()
            .push((archive, entry.to_owned()));
    }

    fn type_name(&self, file_name: &str) -> Option<String> {
        file_name
            .ends_with(".sh")
            .then(|| "Shell Script".to_owned())
    }
}

pub fn desktop(app: &App) -> (Desktop, Arc<TestHost>) {
    let host = Arc::new(TestHost::default());
    let desktop = Desktop::new(app.clone(), host.clone(), "babydeer://localhost/");
    (desktop, host)
}

/// A request as the window sends it.
pub fn from_window<T: DeserializeOwned>(request: Value) -> T {
    serde_json::from_value(request.clone()).unwrap_or_else(|e| panic!("{e}: {request}"))
}

/// Run a job to its end. Questions get the prepared answers.
pub fn run(desktop: &Desktop, request: Value, answers: &[Value]) -> (JobResult, Vec<JobEvent>) {
    let (sender, receiver) = mpsc::channel();
    let job = desktop
        .start(from_window(request), move |event| {
            let _ = sender.send(event);
        })
        .unwrap();
    let mut answers = answers.iter();
    let mut events = Vec::new();
    loop {
        let event = receiver.recv_timeout(Duration::from_secs(60)).unwrap();
        events.push(event.clone());
        match event {
            JobEvent::Question { id, question } => {
                let answer = answers.next();
                let answer = answer.unwrap_or_else(|| panic!("nobody expected {question:?}"));
                desktop.answer(job, id, from_window(answer.clone()));
            }
            JobEvent::Finished { result } => {
                assert!(answers.next().is_none(), "there were fewer questions");
                return (result, events);
            }
            JobEvent::Progress(_) => {}
        }
    }
}

/// The same for a job that is expected to work without questions.
#[track_caller]
pub fn done(desktop: &Desktop, request: Value) -> JobResult {
    let (result, _) = run(desktop, request, &[]);
    assert_eq!(result.error, None);
    assert_eq!(result.problems, []);
    result
}
