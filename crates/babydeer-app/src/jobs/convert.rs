//! Repacking archives into another format, split or joined, or with another
//! password.

use std::{
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::{
    Archive, Error, ErrorCode, Password, Result, ResultExt,
    format::{FormatInfo, MethodInfo, WriteCaps},
    fsutil,
    ops::RepackRequest,
    reader::Selection,
    source::is_same_file,
};
use tempfile::TempPath;

use super::{
    Access, Control, Report, Run, Stop, Work,
    access::{How, Opened},
};
use crate::{
    App, names,
    nested::{Stamp, folder_of},
    options::{ConflictPolicy, CreateOptions, SelfExtractor},
    select::Filter,
};

/// Which archives to repack, and how.
#[derive(Debug, Clone, Default)]
pub struct ConvertRequest {
    pub archives: Vec<PathBuf>,
    pub access: Access,
    /// What to take over.
    pub filter: Filter,
    pub target: Target,
    /// Without a format, archives keep the one they have.
    pub options: CreateOptions,
    pub password: NewPassword,
    /// `None` keeps the comment, an empty one removes it.
    pub comment: Option<String>,
    pub recompress: Recompress,
    pub conflicts: ConflictPolicy,
    /// Make programs instead of plain archives.
    pub self_extracting: Option<SelfExtractor>,
    /// Options for encryption are no mistake for archives without a password; they
    /// just do nothing.
    pub allow_unencrypted: bool,
}

/// Where the new archives go.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Target {
    /// Next to each archive, under the same name.
    #[default]
    Beside,
    Folder(PathBuf),
    /// Under this name; for a single archive.
    File(PathBuf),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum NewPassword {
    /// The one the archive has, if any.
    #[default]
    Keep,
    Remove,
    Set(Password),
}

/// Whether to compress data anew that could be taken over as it is, because the
/// format and the password stay the same.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Recompress {
    /// If it cannot be avoided, with the method the files have, unless there is another
    /// one in the options.
    #[default]
    Never,
    Always,
    /// Only if the new archive would be the same as the old one, which means
    /// neither split nor joined.
    IfPointless,
}

/// An archive that was repacked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Converted {
    /// Ids of the formats before and after.
    pub from: String,
    pub format: String,
    /// The new archive; several files if it is split.
    pub outputs: Vec<PathBuf>,
    pub files: u64,
    pub folders: u64,
    /// Size of the files in it.
    pub bytes: u64,
    /// Size of the archive before and after.
    pub packed_before: u64,
    pub packed: u64,
    pub encrypted: bool,
    pub tested: bool,
    /// The original is in the trash now.
    pub trashed: bool,
}

impl Work for Converted {
    fn files(&self) -> u64 {
        self.files
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn outputs(&self) -> &[PathBuf] {
        &self.outputs
    }

    fn output_size(&self) -> Option<u64> {
        Some(self.packed)
    }
}

impl App {
    /// Repack archives without writing the files to the disk in between. Damaged
    /// files make this fail; [`App::repair`] is for archives that have some.
    pub fn convert(&self, request: &ConvertRequest, control: &Control) -> Report<Converted> {
        let run = Run::new(self, control);
        run.each(&request.archives, |path| run.convert(request, path))
    }
}

impl Run<'_> {
    fn convert(&self, request: &ConvertRequest, path: &Path) -> Result<Converted, Stop> {
        let given = Some(&request.options.format).filter(|f| !f.is_empty());
        // Before a password is asked for in vain.
        let given = given.map(|f| self.app.format(f)).transpose()?;
        let mut opened = self.open(&request.access, path, How::default(), &self.opening())?;
        let format = match given {
            Some(format) => format,
            // Programs are not made for every format.
            None if request.self_extracting.is_some()
                && !babydeer_sfx::FORMATS.contains(&opened.archive.format().id) =>
            {
                self.app.format("7z")?
            }
            None => self.app.format(opened.archive.format().id)?,
        };
        let caps = format.write.unwrap_or(WriteCaps::NONE);
        let selection = request.filter.select(&opened.archive)?;
        let selection = self.unlock(&mut opened, &request.access, selection)?;
        let info = opened.archive.info();
        let old = self.password_of(&opened);

        let mut options = request.options.to_engine();
        options.comment.clone_from(&request.comment);
        options.password = match &request.password {
            NewPassword::Keep => old.clone(),
            NewPassword::Remove => None,
            NewPassword::Set(new) => Some(new.clone()),
        };
        if request.password == NewPassword::Keep && old.is_some() {
            if caps.encryption.is_empty() {
                let e = Error::unsupported_operation(format!(
                    "{} archives cannot be encrypted, and this one is",
                    format.name
                ));
                return Err(e.with_path(path).into());
            }
            options.encrypt_names |= info.names_encrypted && caps.encrypt_names;
        }
        if request.allow_unencrypted && options.password.is_none() {
            options.encrypt_names = false;
            options.encryption = None;
        }
        let mut as_it_is = true;
        if let Some(program) = &request.self_extracting {
            options.stub = Some(program.stub(format)?);
            check_entry_to_run(program, &opened.archive, &selection)?;
            as_it_is = can_program_read(&opened.archive, &selection, old.as_ref());
        }
        let same_format = format.id == opened.archive.format().id;
        if same_format && request.recompress == Recompress::Never {
            let method = || method_of(&opened.archive).map(|m| m.id.to_owned());
            options.method = options.method.or_else(method);
            if options.solid.is_none() && caps.solid {
                options.solid = Some(info.solid);
                // Not every format can keep files together and also encrypt or split them.
                if info.solid && self.check_options(format, &options).is_err() {
                    options.solid = None;
                }
            }
        }
        self.check_options(format, &options)?;

        let split = options.volume_size.is_some();
        let wanted = output_for(request, format, &opened.archive, &selection, path);
        let (output, overwrite) = self.settle_output(&wanted, format, split, request.conflicts)?;
        let folder = names::parent(&output);
        fs::create_dir_all(&folder).at_path(&folder)?;
        let mut sources = info.volumes;
        if sources.is_empty() {
            sources.push(path.to_path_buf());
        }
        let in_place = overwrite && sources.iter().any(|s| is_same_file(s, &output));
        if in_place && (split || sources.len() > 1) {
            let e = Error::invalid_argument("a split archive cannot replace its original");
            return Err(e.with_path(output).into());
        }

        let mut draft = None;
        if in_place {
            // A link to an archive stays one.
            let real = fs::canonicalize(&output).at_path(&output)?;
            let new = real.with_file_name(fsutil::temp_name());
            draft = Some((new, Stamp::of(&real), real));
        }
        let mut trash = request.options.trash_source;
        if trash && !opened.inside.is_empty() {
            self.warn("archive_kept", "it is part of another archive", Some(path));
            trash = false;
        }
        let test = request.options.test || trash;
        let engine_request = RepackRequest {
            output: draft.as_ref().map_or(&output, |(new, ..)| new).clone(),
            format: Some(format.id.to_owned()),
            selection,
            raw: options.password == old
                && as_it_is
                && match request.recompress {
                    Recompress::Never => true,
                    Recompress::Always => false,
                    Recompress::IfPointless => split || sources.len() > 1,
                },
            remove_encryption: request.password == NewPassword::Remove,
            overwrite: overwrite && !in_place,
            options,
        };
        let encrypted = engine_request.options.password.is_some();
        let ctx = self.step(if test { 0.6 } else { 1.0 });
        let engine = &self.app.engine;
        let report = engine.repack(&mut opened.archive, &engine_request, &ctx);
        // Nobody knows the temporary name.
        let renamed = |e: Error| {
            if !in_place || e.path() != Some(&engine_request.output) {
                return e;
            }
            let renamed = Error::new(e.code(), e.message().to_owned()).with_path(&output);
            match e.entry() {
                Some(entry) => renamed.with_entry(entry),
                None => renamed,
            }
        };
        let report = report.map_err(renamed)?;
        // Goes away again unless it takes the place of the original.
        let draft = match draft {
            Some((new, before, real)) => {
                let new = TempPath::try_from_path(new).at_path(&real)?;
                Some((new, before, real))
            }
            None => None,
        };
        self.remember_password(&opened);
        let from = opened.archive.format().id.to_owned();
        let packed_before = opened.archive.packed_size();
        drop(opened);
        if test {
            let password = engine_request.options.password.clone();
            self.verify(&report.summary.files, password)
                .map_err(renamed)?;
        }
        let mut result = Converted {
            from,
            format: format.id.to_owned(),
            files: report.packed_files,
            folders: report.folders,
            bytes: report.summary.input_bytes,
            packed_before,
            packed: report.summary.output_bytes,
            encrypted,
            tested: test,
            trashed: false,
            outputs: report.summary.files,
        };
        if let Some((new, before, real)) = draft {
            if before != Stamp::of(&real) {
                let message = "the archive was changed by another program in the meantime";
                let e = Error::new(ErrorCode::AlreadyExists, message);
                return Err(e.with_path(output).into());
            }
            // Not every file system has owners and permissions.
            if let Ok(old) = fs::symlink_metadata(&real)
                && old.is_file()
            {
                let _ = fsutil::inherit_access(&real, &old, &new);
            }
            let placed = if trash {
                self.app.trash.trash(&real)?;
                result.trashed = true;
                fsutil::rename_new(&new, &real)
            } else {
                fsutil::replace_archive(&new, &real)
            };
            placed.at_path(&output)?;
            fsutil::sync_folder(&names::parent(&real));
            let memory = &self.app.memory;
            memory.set_password(&output, engine_request.options.password);
            result.outputs = vec![output];
        } else if trash && !(request.filter.is_all() && self.tracker.took_everything()) {
            let why = "not everything was taken over, so the archive stays";
            self.warn("archive_kept", why, Some(path));
        } else if trash {
            result.trashed = self.trash(&sources, "archive_kept");
        }
        Ok(result)
    }

    /// The password that opens this archive.
    pub(super) fn password_of(&self, opened: &Opened) -> Option<Password> {
        let info = opened.archive.info();
        let known = || {
            let passwords = &opened.passwords;
            passwords.verified().or_else(|| passwords.current())
        };
        (info.encrypted || info.names_encrypted)
            .then(known)
            .flatten()
    }
}

fn output_for(
    request: &ConvertRequest,
    format: &FormatInfo,
    archive: &Archive,
    selection: &Selection,
    path: &Path,
) -> PathBuf {
    let folder = match &request.target {
        Target::File(file) => return file.clone(),
        Target::Folder(folder) => folder.clone(),
        Target::Beside => folder_of(path),
    };
    let mut name = archive.stem();
    if request.self_extracting.is_some() {
        return folder.join(format!("{name}.exe"));
    }
    if format.write.is_some_and(|w| !w.multiple_entries) {
        // Such formats have no other place for the name of the file.
        let entries = archive.entries().iter();
        let mut files = entries.filter(|e| e.is_file() && selection.contains(e.index));
        if let (Some(only), None) = (files.next(), files.next()) {
            name = only.path.rsplit('/').next().unwrap_or(name);
        }
    }
    folder.join(format!("{name}.{}", names::extension(format)))
}

fn check_entry_to_run(
    program: &SelfExtractor,
    archive: &Archive,
    selection: &Selection,
) -> Result<()> {
    let Some(run) = program.entry_to_run() else {
        return Ok(());
    };
    let entries = archive.entries().iter();
    let mut files = entries.filter(|e| e.is_file() && selection.contains(e.index));
    if files.any(|entry| entry.path == run) {
        return Ok(());
    }
    let e = "the file to start afterwards is not in the archive";
    Err(Error::invalid_argument(e).with_entry(run))
}

/// Whether the program can read what is in an existing archive as it is. It knows neither
/// rare methods nor code pages, by which old archivers turned passwords into keys.
fn can_program_read(archive: &Archive, selection: &Selection, password: Option<&Password>) -> bool {
    let format = archive.format().id;
    let entries = archive.entries().iter();
    let mut methods = entries
        .filter(|entry| selection.contains(entry.index))
        .filter_map(|entry| entry.method.as_deref());
    methods.all(|method| babydeer_sfx::can_unpack(format, method))
        && password.is_none_or(|password| password.as_str().is_ascii())
}

/// The method most files in an archive are compressed with, if it can also be chosen
/// for new ones.
fn method_of(archive: &Archive) -> Option<&'static MethodInfo> {
    let methods = archive.format().write?.methods;
    let mut counts = vec![0_usize; methods.len()];
    for method in archive.entries().iter().filter_map(|e| e.method.as_deref()) {
        // "LZMA2:24 BCJ", "AES-256 Deflate"
        let mut words = method.split(|c: char| !c.is_alphanumeric());
        let is_in = |m: &MethodInfo, word: &str| {
            [m.id, m.name]
                .iter()
                .any(|name| name.eq_ignore_ascii_case(word))
        };
        let found = words.find_map(|word| methods.iter().position(|m| is_in(m, word)));
        if let Some(i) = found {
            counts[i] += 1;
        }
    }
    // Small files are often stored although the others are compressed.
    let compressing = methods.iter().zip(&counts).any(|(m, n)| m.levels && *n > 0);
    let candidates = methods.iter().zip(counts);
    let candidates = candidates.filter(|(m, n)| *n > 0 && (m.levels || !compressing));
    candidates.rev().max_by_key(|(_, n)| *n).map(|(m, _)| m)
}
