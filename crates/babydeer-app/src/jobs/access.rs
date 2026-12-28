//! Opening archives, with passwords from everywhere they may come from.

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{
    Archive, CancelToken, Ctx, Entry, Error, ErrorCode, Password, Result,
    charset::{CodePage, NameEncoding},
    ctx::OutputMeter,
    format::{Input, OpenOptions},
    password::{PasswordProvider, PasswordRequest, Passwords},
    reader::{Flow, MeteredReader, Selection},
    source::SharedSource,
    writer::spool,
};

use super::{Answer, Control, Listener, Question, Run, Stop};
use crate::{
    names::file_name,
    nested::{self, Content, Stamp},
    select::clean_path,
};

/// How to get into archives.
#[derive(Debug, Clone, Default)]
pub struct Access {
    /// Given by the user for these archives.
    pub passwords: Vec<Password>,
    /// Refuse a wrong one even if the archive can be listed without it.
    pub check_passwords: bool,
    /// Also try the passwords the user has saved.
    pub use_saved: bool,
    pub ask: Ask,
    /// Leave out what no password is found for instead of failing.
    pub leave_out_encrypted: bool,
    /// Encoding of names that are not marked as Unicode; `None` detects it.
    pub encoding: Option<String>,
}

/// When to ask for a password.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Ask {
    Never,
    /// A password that was given and is wrong is an error.
    IfNoneGiven,
    #[default]
    Always,
}

impl Access {
    pub(crate) fn name_encoding(&self) -> Result<NameEncoding> {
        match self.encoding.as_deref() {
            None | Some("auto") => Ok(NameEncoding::Auto),
            Some(label) => CodePage::for_label(label)
                .map(NameEncoding::Fixed)
                .ok_or_else(|| Error::invalid_argument(format!("unknown encoding {label:?}"))),
        }
    }
}

/// An archive a job is working on.
pub(super) struct Opened {
    pub archive: Archive,
    pub path: PathBuf,
    /// Names of the archives this one is in, outermost first.
    pub inside: Vec<String>,
    pub passwords: Arc<Passwords>,
    pub(super) asker: Option<Arc<Asker>>,
}

/// Special ways to open an archive.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct How {
    pub lenient: bool,
    pub defer_listing: bool,
}

/// Asks the user for the password of one archive.
pub(super) struct Asker {
    listener: Arc<dyn Listener>,
    cancel: CancelToken,
    asking: Arc<Mutex<()>>,
    archive: String,
    /// The user has given a password before, which must have been wrong.
    given: bool,
    replies: Mutex<Replies>,
}

#[derive(Default)]
struct Replies {
    leave_out: bool,
    save: Vec<Password>,
}

impl Asker {
    fn replies(&self) -> std::sync::MutexGuard<'_, Replies> {
        self.replies.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PasswordProvider for Asker {
    fn password(&self, request: &PasswordRequest<'_>) -> Option<Password> {
        let _one_at_a_time = self.asking.lock().unwrap_or_else(PoisonError::into_inner);
        if self.cancel.is_cancelled() {
            return None;
        }
        let question = Question::Password {
            archive: self.archive.clone(),
            entry: request.entry.map(str::to_owned),
            retry: self.given || request.attempt > 0,
        };
        match self.listener.ask(&question) {
            Answer::Password { password, save } => {
                if save {
                    self.replies().save.push(password.clone());
                }
                Some(password)
            }
            Answer::Skip | Answer::Conflict { .. } => {
                self.replies().leave_out = true;
                None
            }
            Answer::Cancel | Answer::Review { .. } => {
                self.cancel.cancel();
                None
            }
        }
    }
}

pub(super) fn is_password_error(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::PasswordRequired | ErrorCode::WrongPassword
    )
}

impl Run<'_> {
    /// Open an archive, asking for the password if its list is encrypted.
    /// Reading the list of a stream is reported as progress of this step.
    pub(super) fn open(
        &self,
        access: &Access,
        path: &Path,
        how: How,
        ctx: &Ctx,
    ) -> Result<Opened, Stop> {
        let content = match nested::split(path) {
            None => None,
            Some(inside) => Some(self.unpack(access, path, &inside, ctx)?),
        };
        self.open_one(access, path, content, how, ctx)
    }

    /// Unpack an archive that is in another one, or in several.
    fn unpack(
        &self,
        access: &Access,
        path: &Path,
        inside: &nested::Inside,
        ctx: &Ctx,
    ) -> Result<Content, Stop> {
        let stamp = Stamp::of(&inside.file);
        let memory = &self.app.memory;
        // Somebody who looks into an archive has it unpacked already.
        if let Some(known) = memory.content(path, stamp) {
            return Ok(known);
        }
        let mut at = inside.file.clone();
        let mut rest = inside.rest.as_str();
        let mut names = Vec::new();
        let mut content = None;
        loop {
            names.push(file_name(&at));
            let access = self.access_to_outer(access, &at);
            let mut outer = self.open_one(&access, &at, content, How::default(), ctx)?;
            let (entry, left) =
                nested::find(outer.archive.entries(), rest).map_err(|e| e.with_path(&at))?;
            let (index, name) = (entry.index, clean_path(&entry.path).into_owned());
            let found = Content {
                data: self.unpack_entry(&mut outer, &access, index, ctx)?,
                origin: outer.archive.origin().cloned(),
                inside: names.clone(),
            };
            at.extend(name.split('/'));
            memory.set_content(&at, stamp, &found);
            if left.is_empty() {
                return Ok(found);
            }
            rest = left;
            content = Some(found);
        }
    }

    /// The encoding belongs to the archive that is to be opened, not to those around it.
    fn access_to_outer(&self, access: &Access, path: &Path) -> Access {
        Access {
            encoding: self.app.memory.encoding(path),
            ..access.clone()
        }
    }

    fn unpack_entry(
        &self,
        outer: &mut Opened,
        access: &Access,
        index: usize,
        ctx: &Ctx,
    ) -> Result<SharedSource, Stop> {
        let selection = Selection::from_iter([index]);
        self.unlock(outer, access, selection.clone())?;
        let ctx = ctx.quiet_child();
        let meter = OutputMeter::new(outer.archive.packed_size());
        let mut data = None;
        let mut unpack = |entry: &Entry, content: &mut dyn Read| {
            let content = &mut MeteredReader::new(content, &meter, &ctx);
            data = Some(spool(content, &ctx).map_err(|e| e.with_entry(&entry.path))?);
            Ok(Flow::Stop)
        };
        outer.archive.read_entries(&selection, &ctx, &mut unpack)?;
        self.remember_password(outer);
        data.ok_or_else(|| Error::internal("an entry was not delivered").into())
    }

    /// Open a file, or the content of an archive in another one.
    fn open_one(
        &self,
        access: &Access,
        path: &Path,
        content: Option<Content>,
        how: How,
        ctx: &Ctx,
    ) -> Result<Opened, Stop> {
        let asker = self.asker(access, path);
        let mut passwords = Passwords::new(access.passwords.iter().cloned());
        let mut learnt = self.learnt();
        // A password that is given has to be the right one.
        let known = self.app.memory.password(path);
        if let Some(known) = known.filter(|_| access.passwords.is_empty()) {
            learnt.insert(0, known);
        }
        let vault = access.use_saved.then(|| Arc::clone(&self.app.vault));
        if vault.is_some() || !learnt.is_empty() {
            let cancel = self.control.cancel.clone();
            passwords = passwords.with_saved(move || {
                let mut all = learnt;
                all.extend(vault.iter().flat_map(|v| v.all(&cancel)));
                all
            });
        }
        if let Some(asker) = &asker {
            passwords = passwords.with_provider(Arc::clone(asker) as Arc<dyn PasswordProvider>);
        }
        let passwords = Arc::new(passwords);
        let options = OpenOptions {
            passwords: Arc::clone(&passwords),
            encoding: access.name_encoding()?,
            locale: self.app.locale.clone(),
            lenient: how.lenient,
            defer_listing: how.defer_listing,
        };
        let engine = &self.app.engine;
        let (opened, inside) = match content {
            None => (engine.open(path, &options, ctx), Vec::new()),
            Some(content) => {
                let input = Input {
                    origin: content.origin,
                    ..Input::from_source(content.data, file_name(path))
                };
                let opened = engine.open_input(input, &options, ctx);
                (opened.map_err(|e| e.with_path(path)), content.inside)
            }
        };
        Ok(Opened {
            archive: opened.map_err(|e| stop(e, access, asker.as_deref()))?,
            path: path.to_path_buf(),
            inside,
            passwords,
            asker,
        })
    }

    fn asker(&self, access: &Access, path: &Path) -> Option<Arc<Asker>> {
        let Control {
            listener, cancel, ..
        } = &self.control;
        let given = !access.passwords.is_empty();
        let wanted = match access.ask {
            Ask::Never => false,
            Ask::IfNoneGiven => !given,
            Ask::Always => true,
        };
        (wanted && listener.can_ask()).then(|| {
            Arc::new(Asker {
                listener: Arc::clone(listener),
                cancel: cancel.clone(),
                asking: Arc::clone(&self.asking),
                archive: file_name(path),
                given,
                replies: Mutex::default(),
            })
        })
    }

    fn learnt(&self) -> Vec<Password> {
        let learnt = self.learnt.lock();
        learnt.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Make sure that the password is right before anything is written.
    ///
    /// Returns what remains of the selection: without encrypted files, if they
    /// are to be left out.
    pub(super) fn unlock(
        &self,
        opened: &mut Opened,
        access: &Access,
        selection: Selection,
    ) -> Result<Selection, Stop> {
        let locked = |e: &&Entry| e.encrypted && e.is_file() && selection.contains(e.index);
        if !opened.archive.entries().iter().any(|e| locked(&e)) {
            return Ok(selection);
        }
        let ctx = self.context(Arc::new(NoProgress));
        let found = opened.archive.find_password(&ctx);
        let Err(e) = found else { return Ok(selection) };
        if !is_password_error(&e) {
            // A damaged file says nothing about the others, which will show
            // their own state.
            return if e.is_fatal() {
                Err(e.into())
            } else {
                Ok(selection)
            };
        }
        let stop = stop(e, access, opened.asker.as_deref());
        if let Stop::Failed(_) = stop {
            return Err(stop);
        }
        let entries = opened.archive.entries().iter();
        let open = |e: &&Entry| selection.contains(e.index) && !(e.encrypted && !e.is_dir());
        let rest: Selection = entries.filter(open).map(|e| e.index).collect();
        let entries = opened.archive.entries().iter();
        let files = entries.filter(|e| rest.contains(e.index) && e.is_file());
        if files.count() == 0 {
            return Err(stop);
        }
        self.warn(
            "skipped_encrypted",
            "encrypted files were left out",
            opened.archive.path(),
        );
        Ok(rest)
    }

    /// Fail if the password is wrong, although nothing needs it yet. Other problems will
    /// show up in their own time.
    pub(super) fn check_password(&self, opened: &mut Opened) -> Result<()> {
        if !opened.archive.info().encrypted {
            return Ok(());
        }
        let ctx = self.context(Arc::new(NoProgress));
        match opened.archive.find_password(&ctx) {
            Err(e) if is_password_error(&e) || e.is_fatal() => Err(e.with_path(&opened.path)),
            _ => Ok(()),
        }
    }

    /// Call when the work on an archive was successful, to keep its password for
    /// the next one and for the future.
    pub(super) fn remember_password(&self, opened: &Opened) {
        self.keep_password(&opened.path, &opened.passwords, opened.asker.as_deref());
    }

    /// The same when the archive itself is gone.
    pub(super) fn keep_password(&self, path: &Path, passwords: &Passwords, asker: Option<&Asker>) {
        let Some(password) = passwords.verified() else {
            return;
        };
        let memory = &self.app.memory;
        memory.set_password(path, Some(password.clone()));
        let mut learnt = self.learnt.lock().unwrap_or_else(PoisonError::into_inner);
        if !learnt.contains(&password) {
            learnt.insert(0, password.clone());
        }
        drop(learnt);
        if let Some(asker) = asker
            && asker.replies().save.contains(&password)
            && let Err(e) = self.app.vault.set(&asker.archive, &password)
        {
            self.warn("password_not_saved", e.message().to_owned(), None);
        }
    }
}

struct NoProgress;

impl babydeer_core::Observer for NoProgress {}

/// A missing password is no failure if the user has decided to go on without the
/// archive.
fn stop(error: Error, access: &Access, asker: Option<&Asker>) -> Stop {
    let declined = asker.is_some_and(|a| a.replies().leave_out);
    if is_password_error(&error) && (declined || access.leave_out_encrypted) {
        Stop::LeftOut(error)
    } else {
        Stop::Failed(error)
    }
}
