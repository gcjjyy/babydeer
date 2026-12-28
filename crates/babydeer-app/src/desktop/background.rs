//! What a job means for the rest of the computer: it does not go to sleep before the
//! job is done, and other programs stay as fast as ever if that is wanted.

use std::{
    num::NonZeroUsize,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

use crate::settings::Settings;

/// No computer goes to sleep this soon, so short jobs can do without the effort.
const SHORT: Duration = Duration::from_secs(10);

/// Lives as long as the job.
pub(super) struct Background {
    _awake: Awake,
    _yielding: Option<yielding::Yielding>,
}

impl Background {
    /// To be called on the thread of the job, before it starts others.
    pub fn new(settings: &Settings) -> Self {
        Background {
            _awake: Awake::after(SHORT, awake::keep),
            _yielding: settings.low_priority.then(yielding::Yielding::new),
        }
    }
}

/// On how many threads a job runs, or `None` for as many as there are processors.
pub(super) fn threads(settings: &Settings) -> Option<NonZeroUsize> {
    let wanted = NonZeroUsize::new(settings.threads as usize);
    // macOS has no lower priority that a program can take back afterwards.
    let halve = cfg!(target_os = "macos") && settings.low_priority && wanted.is_none();
    if !halve {
        return wanted;
    }
    let all = thread::available_parallelism().ok()?;
    NonZeroUsize::new(all.get().div_ceil(2))
}

/// Keeps the computer awake until it is dropped.
struct Awake {
    _until_dropped: Option<Sender<()>>,
}

impl Awake {
    /// `keep` returns something that keeps the computer awake for as long as it lives.
    fn after<T>(delay: Duration, keep: impl FnOnce() -> T + Send + 'static) -> Self {
        let (sender, dropped) = mpsc::channel::<()>();
        // Asking the system may take a while, which is no reason for the job to wait.
        let started = thread::Builder::new().name("awake".into()).spawn(move || {
            if dropped.recv_timeout(delay) == Err(RecvTimeoutError::Timeout) {
                let _kept = keep();
                let _ = dropped.recv();
            }
        });
        Awake {
            _until_dropped: started.is_ok().then_some(sender),
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod awake {
    use zbus::{Connection, OwnedFd};

    /// The computer may sleep as soon as the file is closed.
    pub fn keep() -> Option<OwnedFd> {
        zbus::block_on(inhibit())
    }

    async fn inhibit() -> Option<OwnedFd> {
        let system = Connection::system().await.ok()?;
        let reply = system.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "Inhibit",
            &(
                "sleep:idle",
                "Baby Deer",
                "Files are being processed",
                "block",
            ),
        );
        reply.await.ok()?.body().deserialize().ok()
    }
}

#[cfg(target_os = "macos")]
mod awake {
    use std::process::{Child, Command, Stdio};

    pub struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub fn keep() -> Option<Running> {
        let mut command = Command::new("/usr/bin/caffeinate");
        // It also ends if this process does not come to the end of the job.
        command
            .arg("-i")
            .arg("-w")
            .arg(std::process::id().to_string());
        let quiet = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        quiet.spawn().ok().map(Running)
    }
}

#[cfg(windows)]
mod awake {
    /// There is no safe way to call `SetThreadExecutionState`.
    pub fn keep() {}
}

#[cfg(target_os = "linux")]
mod yielding {
    /// Concerns only the thread of the job and the ones it starts. They end with it, so
    /// there is nothing to take back.
    pub struct Yielding;

    impl Yielding {
        pub fn new() -> Self {
            let _ = rustix::process::nice(10);
            Yielding
        }
    }
}

/// Fewer threads have to do, see [`threads`].
#[cfg(not(any(target_os = "linux", windows)))]
mod yielding {
    pub struct Yielding;

    impl Yielding {
        pub fn new() -> Self {
            Yielding
        }
    }
}

#[cfg(windows)]
mod yielding {
    use std::sync::Mutex;

    use winsafe::{HPROCESS, co::PRIORITY_CLASS};

    use crate::desktop::locked;

    /// How many jobs give way, and what the priority was before the first of them.
    static JOBS: Mutex<(usize, Option<PRIORITY_CLASS>)> = Mutex::new((0, None));

    /// Threads do not pass their priority on to others here, so it is the whole process
    /// that gives way. The window is drawn by another one.
    pub struct Yielding(());

    impl Yielding {
        pub fn new() -> Self {
            let mut jobs = locked(&JOBS);
            if jobs.0 == 0 {
                let process = HPROCESS::GetCurrentProcess();
                jobs.1 = process.GetPriorityClass().ok();
                let _ = process.SetPriorityClass(PRIORITY_CLASS::BELOW_NORMAL);
            }
            jobs.0 += 1;
            Yielding(())
        }
    }

    impl Drop for Yielding {
        fn drop(&mut self) {
            let mut jobs = locked(&JOBS);
            jobs.0 = jobs.0.saturating_sub(1);
            if jobs.0 == 0
                && let Some(before) = jobs.1.take()
            {
                let _ = HPROCESS::GetCurrentProcess().SetPriorityClass(before);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_job_keeps_the_computer_awake() {
        struct Kept(Sender<&'static str>);
        impl Drop for Kept {
            fn drop(&mut self) {
                let _ = self.0.send("asleep");
            }
        }
        let (sender, events) = mpsc::channel();
        let keep = move || {
            let _ = sender.send("awake");
            Kept(sender)
        };
        let awake = Awake::after(Duration::ZERO, keep.clone());
        assert_eq!(events.recv(), Ok("awake"));
        assert!(events.recv_timeout(Duration::from_millis(50)).is_err());
        drop(awake);
        assert_eq!(events.recv(), Ok("asleep"));

        // Nothing happens for a job that is over quickly.
        drop(Awake::after(Duration::from_secs(60), keep));
        assert!(events.recv().is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_job_that_gives_way_affects_nobody_else() {
        let priority = || rustix::process::getpriority_process(None).unwrap();
        let before = priority();
        let settings = Settings {
            low_priority: true,
            ..Settings::default()
        };
        let inside = thread::spawn(move || {
            let _background = Background::new(&settings);
            thread::spawn(priority).join().unwrap()
        });
        assert_eq!(inside.join().unwrap(), (before + 10).min(19));
        assert_eq!(priority(), before);
    }
}
