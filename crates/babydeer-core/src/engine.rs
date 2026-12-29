//! Recognising, opening and creating archives across all formats.

mod archive;
mod download;
mod embedded;
mod parts;
mod patterns;

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) use self::archive::no_such_entry;
pub use self::{archive::Archive, embedded::program_end, parts::concat_files, patterns::Patterns};
use self::{
    download::failed_download,
    parts::{InParts, numbered_parts, part_after, split_numbered},
};
use crate::{
    ctx::Ctx,
    error::{Error, ErrorCode, Result, ResultExt},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, PROBE_HEAD_LEN, Probe},
    origin::OriginMark,
    output::Output,
    reader::classify,
    source::SourceExt,
    stamp::Stamp,
    writer::{ArchiveWriter, CreateOptions},
};

/// The set of supported formats.
#[derive(Clone)]
pub struct Engine {
    handlers: Arc<[Arc<dyn FormatHandler>]>,
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.formats().map(|i| i.id))
            .finish()
    }
}

/// One interpretation of a file.
#[derive(Clone)]
pub struct Candidate {
    pub handler: Arc<dyn FormatHandler>,
    pub format: &'static FormatInfo,
    pub confidence: Confidence,
}

impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{:?}", self.format.id, self.confidence)
    }
}

impl Engine {
    pub fn new(handlers: Vec<Arc<dyn FormatHandler>>) -> Self {
        Engine {
            handlers: handlers.into(),
        }
    }

    pub fn formats(&self) -> impl Iterator<Item = &'static FormatInfo> + '_ {
        self.handlers.iter().flat_map(|h| h.formats())
    }

    pub fn format_by_id(&self, id: &str) -> Option<(&Arc<dyn FormatHandler>, &'static FormatInfo)> {
        self.handlers
            .iter()
            .flat_map(|h| h.formats().iter().map(move |f| (h, f)))
            .find(|(_, f)| f.id.eq_ignore_ascii_case(id))
    }

    /// The format a file name suggests, by its longest matching extension.
    pub fn format_by_name(
        &self,
        name: &str,
    ) -> Option<(&Arc<dyn FormatHandler>, &'static FormatInfo)> {
        let name = name.to_lowercase();
        self.handlers
            .iter()
            .flat_map(|h| h.formats().iter().map(move |f| (h, f)))
            .filter_map(|(h, f)| Some((matching_extension(&name, f)?.len(), h, f)))
            .max_by_key(|&(len, _, f)| (len, f.write.is_some()))
            .map(|(_, h, f)| (h, f))
    }

    /// The archive name without volume number and archive extensions, used to
    /// name the folder it is extracted to.
    pub fn stem<'a>(&self, name: &'a str) -> &'a str {
        let mut stem = name;
        if let Some((base, _)) = split_numbered(stem) {
            stem = base;
        }
        if let Some((_, format)) = self.format_by_name(stem)
            && let Some(ext) = matching_extension(&stem.to_lowercase(), format)
            // Lower-casing can change the length of exotic letters.
            && let Some(base) = stem.get(..stem.len() - ext.len() - 1)
        {
            stem = base;
        } else if let Some((base, last)) = stem.rsplit_once('.')
            && last.eq_ignore_ascii_case("exe")
        {
            // An archive that unpacks itself.
            stem = base;
        }
        // name.part01.rar, name.vol1.egg
        if let Some((base, last)) = stem.rsplit_once('.') {
            let last = last.to_ascii_lowercase();
            let digits = last
                .strip_prefix("part")
                .or_else(|| last.strip_prefix("vol"));
            if digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())) {
                stem = base;
            }
        }
        let stem = stem.trim_end_matches(['.', ' ']);
        if stem.is_empty() { name } else { stem }
    }

    /// Split off a recognised archive suffix, or just the last extension for
    /// other files. For example, `photos.tar.gz` gives `photos` and `.tar.gz`.
    pub fn split_extension<'a>(&self, name: &'a str) -> (&'a str, &'a str) {
        let stem = self.stem(name);
        if stem.len() < name.len() && name.starts_with(stem) {
            return name.split_at(stem.len());
        }
        match name.rfind('.') {
            Some(dot) if dot > 0 => name.split_at(dot),
            _ => (name, ""),
        }
    }

    /// Base name for an archive of the selection, before applying user settings
    /// or resolving conflicts. The caller supplies the folder flag so a shell
    /// menu can suggest a name without accessing the selected files.
    pub fn suggested_stem(&self, first: &Path, multiple: bool, is_folder: bool) -> String {
        let source = if multiple {
            first.parent()
        } else {
            Some(first)
        };
        let Some(name) = source.and_then(Path::file_name) else {
            return "archive".to_owned();
        };
        let name = name.to_string_lossy();
        if multiple || is_folder {
            name.into_owned()
        } else {
            self.split_extension(&name).0.to_owned()
        }
    }

    /// All interpretations of a file, most likely first.
    pub fn identify(&self, input: &Input) -> Result<Vec<Candidate>> {
        let head = input.source.read_up_to_at(0, PROBE_HEAD_LEN)?;
        let name = input.name.to_lowercase();
        let probe = Probe {
            head: &head,
            source: &input.source,
            name: &name,
        };
        let mut found: Vec<Candidate> = self
            .handlers
            .iter()
            .filter_map(|handler| {
                let (format, confidence) = handler.probe(&probe)?;
                Some(Candidate {
                    handler: Arc::clone(handler),
                    format,
                    confidence,
                })
            })
            .collect();
        found.sort_by_key(|c| std::cmp::Reverse(c.confidence));
        Ok(found)
    }

    /// Open an archive file, resolving multi-volume sets.
    pub fn open(
        &self,
        path: impl AsRef<Path>,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Archive> {
        let path = path.as_ref();
        let (input, volumes, next) = self.resolve(path)?;
        let opened = self.open_input(input, options, ctx);
        let mut archive = match next {
            Some(next) => {
                let mut archive = opened
                    .map_err(|e| InParts::explain(e, &next))
                    .at_path(path)?;
                archive.reader = Box::new(InParts {
                    archive: archive.reader,
                    next: next.into(),
                });
                archive
            }
            None => opened.at_path(path)?,
        };
        if archive.volumes.is_empty() {
            archive.volumes = volumes;
        }
        Ok(archive)
    }

    /// Find the file(s) to read when the user points at `path`, and the name of the
    /// part that may be missing if they are numbered.
    fn resolve(&self, path: &Path) -> Result<(Input, Vec<PathBuf>, Option<PathBuf>)> {
        // Several formats may use the same ending ("a01"), so the one whose first
        // volume exists is right. They rely on names that a file can really have.
        let handlers = if path.is_file() {
            &self.handlers[..]
        } else {
            &[]
        };
        let answers = handlers.iter().filter_map(|h| h.first_volume(path));
        let firsts: Vec<PathBuf> = answers.filter(|p| p != path).collect();
        if let Some(first) = firsts.iter().find(|p| p.exists()) {
            return Ok((Input::from_path(first)?, vec![first.clone()], None));
        }
        if let Some(missing) = firsts.first() {
            return Err(Error::new(
                ErrorCode::MissingVolume,
                "the first volume of this archive is missing",
            )
            .with_path(missing));
        }

        if let Some(parts) = numbered_parts(path)? {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            // In a self-extracting archive the first part has no number.
            let name = split_numbered(&name).map_or(&*name, |(base, _)| base);
            let input = Input {
                source: concat_files(&parts)?,
                path: parts.first().cloned(),
                name: name.to_owned(),
                origin: parts.iter().find_map(|p| OriginMark::of(p)),
            };
            let next = parts.last().and_then(|last| part_after(last));
            return Ok((input, parts, next));
        }
        Ok((Input::from_path(path)?, vec![path.to_path_buf()], None))
    }

    /// Open an archive from any source, e.g. one nested in another archive.
    pub fn open_input(&self, input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Archive> {
        let candidates = self.identify(&input)?;
        let mut first_error = None;
        for candidate in &candidates {
            match self.open_as(candidate, input.clone(), options, ctx) {
                Ok(archive) => return Ok(archive),
                Err(e) if is_conclusive(&e) => return Err(e),
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        if let Some(archive) = self.open_embedded(&input, options, ctx)? {
            return Ok(archive);
        }
        // Whatever its name promises, this is what went wrong.
        if let Some(error) = failed_download(&input.source)? {
            return Err(error);
        }
        Err(first_error.unwrap_or_else(|| {
            Error::new(
                ErrorCode::UnknownFormat,
                "the file is not an archive in any supported format",
            )
        }))
    }

    pub fn open_as(
        &self,
        candidate: &Candidate,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Archive> {
        let packed_size = input.source.size();
        let (path, name) = (input.path.clone(), input.name.clone());
        let origin = input.origin.clone();
        let stamp = path.as_deref().and_then(Stamp::of);
        let mut reader = candidate
            .handler
            .open(candidate.format, input, options, ctx)
            .map_err(classify)?;
        if !options.defer_listing && !reader.is_listed() {
            ctx.begin(None, None, Some(packed_size));
            reader.list(ctx).map_err(classify)?;
        }
        ctx.limits().check_entries(reader.entries().len() as u64)?;
        debug_assert!(
            reader
                .entries()
                .iter()
                .enumerate()
                .all(|(i, e)| e.index == i),
            "{} returned wrong indices",
            candidate.format.id
        );
        let volumes = reader.info().volumes.clone();
        // Handlers that find further volumes on their own only got one of them.
        let packed_size = if volumes.len() > 1 {
            let sizes = volumes
                .iter()
                .map(|v| std::fs::metadata(v).map(|m| m.len()));
            sizes.sum::<std::io::Result<u64>>().unwrap_or(packed_size)
        } else {
            packed_size
        };
        Ok(Archive {
            stem: self.stem(&name).to_owned(),
            reader,
            format: candidate.format,
            path,
            stamp,
            packed_size,
            origin: origin.or_else(|| volumes.iter().find_map(|v| OriginMark::of(v))),
            volumes,
            sfx_offset: 0,
            passwords: Arc::clone(&options.passwords),
        })
    }

    /// Start a new archive. The format is `format_id`, or derived from the name.
    pub fn create(
        &self,
        path: impl AsRef<Path>,
        format_id: Option<&str>,
        options: &CreateOptions,
        overwrite: bool,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        self.create_protecting(path.as_ref(), format_id, options, overwrite, &[], ctx)
    }

    pub(crate) fn create_protecting(
        &self,
        path: &Path,
        format_id: Option<&str>,
        options: &CreateOptions,
        overwrite: bool,
        protected: &[PathBuf],
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        let (handler, format) = self.writable_format(path, format_id)?;
        validate_options(format, options)?;
        if options.stub.is_some() && handler.embedded_magic().is_empty() {
            return Err(Error::unsupported_operation(format!(
                "{} archives cannot be self-extracting",
                format.name
            )));
        }
        let mut output = Output::create_protecting(
            path,
            options.volume_size,
            overwrite,
            Output::naming_for(handler, options),
            protected,
        )?;
        if let Some(stub) = &options.stub {
            output.set_stub(stub)?;
        }
        handler.create(format, output, options, ctx).at_path(path)
    }

    /// Resolve the format for a new archive.
    pub fn writable_format(
        &self,
        path: &Path,
        format_id: Option<&str>,
    ) -> Result<(&Arc<dyn FormatHandler>, &'static FormatInfo)> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let found = match format_id {
            Some(id) => self
                .format_by_id(id)
                .or_else(|| self.format_by_name(&format!("x.{id}")))
                .ok_or_else(|| Error::invalid_argument(format!("unknown archive format {id:?}"))),
            None => self.format_by_name(&name).ok_or_else(|| {
                Error::invalid_argument(format!(
                    "cannot tell the archive format from the name {name:?}"
                ))
            }),
        }?;
        if found.1.write.is_none() {
            return Err(Error::unsupported_operation(format!(
                "{} archives can only be opened, not created",
                found.1.name
            )));
        }
        Ok(found)
    }
}

/// Errors that show that the format was the right one, so that there is no point
/// in trying others. The user may already have been asked for the password.
fn is_conclusive(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::Cancelled
            | ErrorCode::PasswordRequired
            | ErrorCode::WrongPassword
            | ErrorCode::MissingVolume
    )
}

/// Reject combinations the format cannot do instead of silently ignoring them;
/// losing encryption without notice would be a disaster.
fn validate_options(format: &FormatInfo, options: &CreateOptions) -> Result<()> {
    let Some(caps) = &format.write else {
        return Err(Error::unsupported_operation("the format is read-only"));
    };
    let refuse = |what: &str| {
        Err(Error::unsupported_operation(format!(
            "{} archives do not support {what}",
            format.name
        )))
    };
    if options.level > 9 {
        return Err(Error::invalid_argument("the level must be between 0 and 9"));
    }
    if options.password.is_some() && caps.encryption.is_empty() {
        return refuse("passwords");
    }
    if options.password.as_ref().is_some_and(|p| p.is_empty()) {
        return Err(Error::invalid_argument("the password must not be empty"));
    }
    if let Some(scheme) = &options.encryption
        && !caps
            .encryption
            .iter()
            .any(|e| e.id.eq_ignore_ascii_case(scheme))
    {
        let known: Vec<_> = caps.encryption.iter().map(|e| e.id).collect();
        return Err(Error::invalid_argument(if known.is_empty() {
            format!("{} archives do not support encryption", format.name)
        } else {
            format!(
                "{} does not know the encryption {scheme:?}; choose one of {}",
                format.name,
                known.join(", ")
            )
        }));
    }
    if options.encryption.is_some() && options.password.is_none() {
        return Err(Error::invalid_argument("encryption needs a password"));
    }
    if let Some(key) = options
        .extra
        .keys()
        .find(|key| !caps.extra.iter().any(|known| known.key == *key))
    {
        let known: Vec<_> = caps.extra.iter().map(|e| e.key).collect();
        return Err(Error::invalid_argument(if known.is_empty() {
            format!("{} has no expert options", format.name)
        } else {
            format!(
                "{} does not know the option {key:?}; it has {}",
                format.name,
                known.join(", ")
            )
        }));
    }
    if options.encrypt_names && !caps.encrypt_names {
        return refuse("hiding file names");
    }
    if options.encrypt_names && options.password.is_none() {
        return Err(Error::invalid_argument(
            "hiding file names needs a password",
        ));
    }
    if options.volume_size.is_some() && !caps.volumes {
        return refuse("splitting into volumes");
    }
    if options.comment.is_some() && !caps.comment {
        return refuse("comments");
    }
    if options.solid == Some(true) && !caps.solid {
        return refuse("solid compression");
    }
    if let Some(method) = &options.method
        && !caps
            .methods
            .iter()
            .any(|m| m.id.eq_ignore_ascii_case(method))
    {
        let known: Vec<_> = caps.methods.iter().map(|m| m.id).collect();
        return Err(Error::invalid_argument(format!(
            "cannot write {} archives with the method {method:?}; choose one of {}",
            format.name,
            known.join(", ")
        )));
    }
    Ok(())
}

fn matching_extension(lower_name: &str, format: &FormatInfo) -> Option<&'static str> {
    format
        .extensions
        .iter()
        .copied()
        .filter(|ext| {
            lower_name
                .strip_suffix(ext)
                .is_some_and(|stem| stem.len() > 1 && stem.ends_with('.'))
        })
        .max_by_key(|ext| ext.len())
}
