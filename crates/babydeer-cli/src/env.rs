//! What a command can use, apart from its options.

use std::{
    env, fs,
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

use babydeer_app::{App, jobs::Control, text};
use babydeer_core::{CancelToken, Error, Limits, Password};
use babydeer_platform::Programs;

use crate::{outcome::Notice, ui::Ui};

/// The surroundings of a command.
#[derive(Debug)]
pub struct Env {
    pub app: App,
    pub control: Control,
    /// Somebody at a terminal who can be asked.
    pub person: Option<Arc<Ui>>,
    /// Questions whether something is really wanted are answered already.
    pub yes: bool,
    pub stdin: Stdin,
}

/// Can only be used for one thing.
#[derive(Debug)]
pub struct Stdin {
    taken: AtomicBool,
    cancel: CancelToken,
}

/// Standard input, read by a thread of its own: Ctrl+C has to end the program even if
/// nothing ever arrives.
struct Incoming {
    chunks: Receiver<io::Result<Vec<u8>>>,
    current: io::Cursor<Vec<u8>>,
    cancel: CancelToken,
}

impl Incoming {
    fn start(cancel: CancelToken) -> io::Result<Self> {
        let (sender, chunks) = mpsc::sync_channel(4);
        let read = move || {
            let mut source = io::stdin().lock();
            loop {
                let mut chunk = vec![0; 128 * 1024];
                // Whatever is there: a password has to work before the other side closes.
                let result = match source.read(&mut chunk) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    result => result,
                };
                let last = !matches!(result, Ok(1..));
                let result = result.map(|count| {
                    chunk.truncate(count);
                    chunk
                });
                // Nobody listens any more once enough was read.
                if sender.send(result).is_err() || last {
                    break;
                }
            }
        };
        thread::Builder::new().name("stdin".into()).spawn(read)?;
        Ok(Self {
            chunks,
            current: io::Cursor::default(),
            cancel,
        })
    }
}

impl Read for Incoming {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.current.read(buffer)?;
            if count > 0 || buffer.is_empty() {
                return Ok(count);
            }
            if self.cancel.is_cancelled() {
                return Err(Error::cancelled().into());
            }
            match self.chunks.recv_timeout(Duration::from_millis(100)) {
                Ok(chunk) => {
                    self.current = io::Cursor::new(chunk?);
                    if self.current.get_ref().is_empty() {
                        return Ok(0);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
    }
}

impl Stdin {
    pub fn new(cancel: CancelToken) -> Self {
        Self {
            taken: AtomicBool::new(false),
            cancel,
        }
    }

    fn take(&self) -> Result<Incoming, Notice> {
        if self.taken.swap(true, Ordering::Relaxed) {
            return Err(Notice::usage(
                "standard input can only be used for one thing",
            ));
        }
        Incoming::start(self.cancel.clone()).map_err(|e| Error::from(e).into())
    }

    /// The first line, without the end of the line.
    pub fn line(&self) -> Result<String, Notice> {
        first_line(self.take()?)
    }

    pub fn bytes(&self) -> Result<Vec<u8>, Notice> {
        let mut bytes = Vec::new();
        let read = self.take()?.read_to_end(&mut bytes);
        read.map_err(|e| Notice::from(Error::from(e)))?;
        Ok(bytes)
    }

    pub fn text(&self) -> Result<String, Notice> {
        let mut text = String::new();
        let read = self.take()?.read_to_string(&mut text);
        read.map_err(|e| Notice::from(Error::from(e)))?;
        Ok(text)
    }
}

/// The first line of a file or stream, limited to a sensible length.
pub fn first_line(source: impl Read) -> Result<String, Notice> {
    let mut line = String::new();
    let read = io::BufReader::new(source.take(64 * 1024)).read_line(&mut line);
    read.map_err(|e| Notice::from(Error::from(e)))?;
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(line)
}

/// An archive named on the command line.
#[derive(Debug)]
pub struct Input {
    pub path: PathBuf,
    /// Holds what came from standard input.
    _folder: Option<tempfile::TempDir>,
}

/// Stands for standard input or output.
pub fn is_dash(path: &Path) -> bool {
    path.as_os_str() == "-"
}

/// For runs without a person, who would see how much comes out of an archive and could
/// stop it. Announcing twenty thousand times its size does not help an archive then.
pub fn unattended_limits() -> Limits {
    Limits {
        ratio_of_announced: true,
        ..Limits::default()
    }
}

impl Env {
    /// Go on only if this is really wanted. Takes the key of the question.
    pub fn confirm(&self, question: &str) -> Result<(), Notice> {
        if self.yes {
            return Ok(());
        }
        let Some(ui) = &self.person else {
            return Err(Notice::usage("this has to be confirmed with --yes"));
        };
        match ui.confirm(&text!(ui.texts, question), &self.control.cancel) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::cancelled().into()),
            Err(e) => Err(Error::from(e).into()),
        }
    }

    /// Let the user think of a password. Asks twice, because a mistake would
    /// lock the archive for good.
    pub fn ask_new_password(&self) -> Result<Password, Notice> {
        let Some(ui) = &self.person else {
            let e = "there is nobody to ask for a password; use --password-env or --password-file";
            return Err(Notice::usage(e));
        };
        let ask = |key: &str| {
            let answer = ui.ask_password(&text!(ui.texts, key), &self.control.cancel);
            let answer = answer.map_err(Error::from)?;
            answer
                .filter(|a| !a.is_empty())
                .ok_or_else(Error::cancelled)
        };
        loop {
            let password = ask("cli.newPassword")?;
            if ask("cli.repeatPassword")? == password {
                return Ok(password);
            }
            ui.note(&text!(ui.texts, "cli.passwordsDiffer"));
        }
    }

    /// An archive is read more than once and at random, so standard input is
    /// written to a file first.
    pub fn input(&self, path: &Path) -> Result<Input, Notice> {
        if !is_dash(path) {
            return Ok(Input {
                path: path.to_path_buf(),
                _folder: None,
            });
        }
        let mut source = self.stdin.take()?;
        let mut save = || -> io::Result<Input> {
            let folder = private_folder()?;
            // Folders are named after the archive.
            let path = folder.path().join("stdin");
            let mut file = fs::File::create_new(&path)?;
            let mut buffer = vec![0; 128 * 1024];
            loop {
                if !self.control.cancel.may_proceed() {
                    return Err(Error::cancelled().into());
                }
                match source.read(&mut buffer)? {
                    0 => break,
                    n => io::Write::write_all(&mut file, &buffer[..n])?,
                }
            }
            Ok(Input {
                path,
                _folder: Some(folder),
            })
        };
        save().map_err(|e| Notice::from(Error::from(e)))
    }

    pub fn inputs(&self, paths: &[PathBuf]) -> Result<Vec<Input>, Notice> {
        paths.iter().map(|p| self.input(p)).collect()
    }
}

/// A temporary folder nobody else can look into.
pub fn private_folder() -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.prefix("babydeer-").tempdir()
}

/// Paths in results are absolute, so that they still make sense elsewhere.
pub fn absolute(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    absolute.display().to_string()
}

/// This program and the desktop app that was installed with it.
pub fn programs() -> Programs {
    let found = Programs::find();
    match env::var_os("BABYDEER_APP").map(PathBuf::from) {
        Some(named) => Programs {
            gui: Some(named).filter(|p| p.is_file()),
            ..found
        },
        None => found,
    }
}
