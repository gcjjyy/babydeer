//! Only a wake-up crosses the process boundary. The actual request stays in
//! the user's private starts folder, including non-Unicode and shell arguments.

use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use crate::start::Start;

pub enum Instance {
    First(Listener),
    Delivered,
    Independent,
}

pub struct Listener {
    folder: PathBuf,
    signal: native::Signal,
}

impl Listener {
    pub fn listen(self, follow: impl Fn(&Start)) {
        while self.signal.wait() {
            for start in Start::take_from(&self.folder) {
                follow(&start);
            }
        }
    }
}

/// Elect one receiver per settings directory. A simultaneous second launch
/// can signal it before the window is ready. If the receiver exits, reclaim
/// the request only if it hasn't already been taken.
pub fn register(folder: &Path, start: &Start) -> Instance {
    let mut hash = DefaultHasher::new();
    folder.hash(&mut hash);
    let name = format!("BabyDeer-{:016x}", hash.finish());
    let Some((signal, first)) = native::Signal::open(&name) else {
        return Instance::Independent;
    };
    if first {
        return Instance::First(Listener {
            folder: folder.to_owned(),
            signal,
        });
    }
    let Ok(file) = start.leave_in(folder) else {
        return Instance::Independent;
    };
    if signal.wake() {
        for _ in 0..200 {
            if !file.exists() {
                return Instance::Delivered;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    // Exactly one process can remove this file. That one handles the request.
    match fs::remove_file(file) {
        Ok(()) => Instance::Independent,
        Err(_) => Instance::Delivered,
    }
}

#[cfg(target_os = "linux")]
mod native {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixDatagram},
    };

    pub struct Signal(UnixDatagram);

    impl Signal {
        pub fn open(name: &str) -> Option<(Self, bool)> {
            // Abstract sockets need no stale file cleanup after a crash.
            let address = SocketAddr::from_abstract_name(name).ok()?;
            match UnixDatagram::bind_addr(&address) {
                Ok(receiver) => Some((Self(receiver), true)),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                    let sender = UnixDatagram::unbound().ok()?;
                    sender.connect_addr(&address).ok()?;
                    sender.set_nonblocking(true).ok()?;
                    Some((Self(sender), false))
                }
                Err(_) => None,
            }
        }

        pub fn wait(&self) -> bool {
            #[cfg(test)]
            self.0
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            self.0.recv(&mut [0]).is_ok()
        }

        pub fn wake(&self) -> bool {
            self.0.send(&[1]).is_ok()
        }
    }
}

#[cfg(windows)]
mod native {
    use winsafe::{GetLastError, HEVENT, SetLastError, co, guard::CloseHandleGuard};

    pub struct Signal(CloseHandleGuard<HEVENT>);

    impl Signal {
        pub fn open(name: &str) -> Option<(Self, bool)> {
            let name = format!(r"Local\{name}");
            SetLastError(co::ERROR::SUCCESS);
            let event = HEVENT::CreateEvent(None, false, false, Some(&name)).ok()?;
            Some((Self(event), GetLastError() != co::ERROR::ALREADY_EXISTS))
        }

        pub fn wait(&self) -> bool {
            self.0
                .WaitForSingleObject(cfg!(test).then_some(5000))
                .is_ok_and(|state| state == co::WAIT::OBJECT_0)
        }

        pub fn wake(&self) -> bool {
            self.0.SetEvent().is_ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_start_is_delivered_once_and_another_profile_is_independent() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("starts");
        let request = Start {
            arguments: vec!["한글 파일.zip".into(), "photos & books.egg".into()],
            folder: dir.path().to_owned(),
        };
        let Instance::First(listener) = register(&folder, &request) else {
            panic!("expected a new receiver");
        };
        assert!(matches!(
            register(&dir.path().join("other"), &request),
            Instance::First(_)
        ));
        thread::scope(|scope| {
            let second = scope.spawn(|| register(&folder, &request));
            let deadline = std::time::Instant::now() + Duration::from_secs(4);
            while !folder.exists() && !second.is_finished() && std::time::Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(folder.exists());
            assert!(listener.signal.wait());
            assert_eq!(Start::take_from(&folder), std::slice::from_ref(&request));
            assert!(matches!(second.join().unwrap(), Instance::Delivered));
            assert!(Start::take_from(&folder).is_empty());
        });
        drop(listener);
        assert!(matches!(register(&folder, &request), Instance::First(_)));
    }
}
